//! The launcher's other services: the last crash and its report on GitHub, the logs' zip, the
//! saves of a Clancy folder beside this one, the shader cache, NVIDIA's shader heap.

use std::path::{Path, PathBuf};

use crate::paths::{Layer, Root};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// The newest of Clancy's crashes a `crashes.log` holds (`unix time <n>, process <pid>`, with
/// `, build <name>` since 1.9.6, and the next line), if it is under three days old.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Crash {
    pub when: i64,
    pub what: String,
    /// The build that crashed, where the entry says it (none before 1.9.6).
    pub build: Option<String>,
}

/// The build this launcher belongs to, as a crash entry names it (`v1.9.8`; a release may add a
/// suffix of its own, `v1.9.8-amd`).
fn current_build() -> String {
    format!("v{}", env!("CARGO_PKG_VERSION"))
}

impl Crash {
    /// Whether the entry is of `build` (`v1.9.8`, or `v1.9.8-<suffix>`).
    fn is_of(&self, build: &str) -> bool {
        self.build.as_deref().is_some_and(|b| b == build || b.strip_prefix(build).is_some_and(|rest| rest.starts_with('-')))
    }
}

/// The newest crash of the game now installed: of the current build where any entry names it,
/// else the newest of all (before 1.9.6 an entry names no build). Over every title's
/// `crashes.log`.
pub fn last_crash(layer: Option<&Layer>) -> Option<Crash> {
    let data = layer?.data.clone();
    let build = current_build();
    let mut best: Option<Crash> = None;
    for title in std::fs::read_dir(&data).ok()?.flatten() {
        let Ok(text) = std::fs::read_to_string(title.path().join("crashes.log")) else { continue };
        if let Some(c) = newest_in(&text, &build)
            && best.as_ref().is_none_or(|b| (c.is_of(&build), c.when) > (b.is_of(&build), b.when))
        {
            best = Some(c);
        }
    }
    let best = best?;
    (crate::paths::unix_now() - best.when <= 3 * 24 * 3600).then_some(best)
}

/// The text key of what to try for a crash whose line is `what`: the card stopped (device
/// removed: its memory full, or Windows resetting it for taking too long), the known crash while
/// loading, memory, or the report.
pub fn crash_hint(what: &str) -> &'static str {
    let w = what.to_ascii_lowercase();
    if ["0x887a0005", "0x887a0006", "0x887a0007", "device removed", "device_hung", "device hung"].iter().any(|k| w.contains(k)) {
        "hint_device_removed"
    } else if w.contains("+0x23cf683") {
        "hint_load_crash"
    } else if w.contains("+0x4da6315") {
        // (the report's line on the read, which `newest_in` adds)
        if w.contains("the drive stopped answering") { "hint_drive_gone" } else { "hint_game_file" }
    } else if w.contains("+0x2237178") || w.contains("+0x2237320") {
        // The packages could not be mounted: `appdata0.rpf` missing, renamed or not beside the exe.
        "hint_rpf_mount"
    } else if w.contains("+0x1ce6e13") || w.contains("+0x29defb1") || w.contains("+0x56edab") {
        "hint_game_file"
    } else if w.contains("+0x2219650") {
        "hint_series_s_native"
    } else if w.contains("msvcp140") || w.contains("vcruntime140") {
        // An old Visual C++ runtime on the PC (MSVCP140.dll+0x18c34 at the first lock).
        "hint_vc_runtime"
    } else if w.contains("commit limit was reached") {
        // The allocator's report of a refusal with Windows' commit at its limit (1.9.8): the page
        // file is too small for the game and what else runs.
        "hint_commit_limit"
    } else if ["0x8007000e", "out of memory", "e_outofmemory"].iter().any(|k| w.contains(k)) {
        "hint_memory"
    } else {
        "hint_generic"
    }
}

/// The entry of `text` to report: the newest that is Clancy's and of `build` where there is one,
/// else the newest that is Clancy's. Its crash line starts with `clancy:` (another program may
/// write the same file in the same data folder, with lines of its own). The newest by the time
/// the entry says, whatever its place in the file (a file put together from two, or a clock set
/// back, has them out of order); of two at the same second the one that says where the card
/// faulted or stopped (one removal can be written twice in the same second, the second time by a
/// creation that found it, with less to say: #1204, #1207), else the later one.
///
/// A panic of the same process up to [`PANIC_LEADS_S`] before the entry chosen is reported in
/// its place: a thread of the layer that panicked leaves the game going wrong, and what ends it
/// later (a command list that cannot close, out of memory) only follows from it (#1248). A
/// panic's message, on the line after its "panicked at ...:", joins its line (#1262).
fn newest_in(text: &str, build: &str) -> Option<Crash> {
    let lines: Vec<&str> = text.lines().collect();
    let mut end = lines.len();
    let mut best: Option<(Crash, bool, Option<u64>)> = None;
    // The panics seen: when, process, the entry, whether of `build`.
    let mut panics: Vec<(Crash, Option<u64>)> = Vec::new();
    for i in (0..lines.len()).rev() {
        if let Some(rest) = lines[i].strip_prefix("unix time ")
            && let Some((n, fields)) = rest.split_once(',')
            && let Ok(when) = n.trim().parse::<i64>()
        {
            let entry = &lines[i + 1..end];
            end = i;
            let mut what = entry.first().map_or(String::new(), |l| l.trim().to_owned());
            if !what.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("clancy:")) {
                continue;
            }
            let panic = is_panic(&what);
            if panic
                && what.ends_with(':')
                && let Some(message) = entry.iter().skip(1).map(|l| l.trim()).find(|l| !l.is_empty())
            {
                what.push(' ');
                what.push_str(message);
            }
            // Which read of the game's files failed, where the report says it (1.9.1).
            if let Some(read) = entry.iter().find_map(|l| l.trim().strip_prefix("the read that failed: ")) {
                what.push_str(&format!(" ({read})"));
            }
            // Windows had no memory left to promise (the native engine's report says it on a line of its own).
            if !what.contains("commit limit was reached") && entry.iter().any(|l| l.contains("the PC's commit limit was reached")) {
                what.push_str(" (the PC's commit limit was reached)");
            }
            let field = |name: &str| {
                fields.split(',').find_map(|f| f.trim().strip_prefix(name)).map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
            };
            let process = field("process ").and_then(|p| p.parse::<u64>().ok());
            let found = Crash { when, what, build: field("build ") };
            if panic {
                panics.push((found.clone(), process));
            }
            let detailed = entry.iter().any(|l| l.contains("page fault") || l.contains("breadcrumbs"));
            // Walking back from the end: a later entry wins a full tie, so only a newer or a more
            // detailed one replaces.
            let key = |c: &Crash, detailed: bool| (c.is_of(build), c.when, detailed);
            if best.as_ref().is_none_or(|(b, d, _)| key(&found, detailed) > key(b, *d)) {
                best = Some((found, detailed, process));
            }
        }
    }
    let (chosen, _, process) = best?;
    if is_panic(&chosen.what) || process.is_none() {
        return Some(chosen);
    }
    // The newest panic of the same process in the time before; of two at one second the later
    // in the file (the first found walking back).
    let leading = panics
        .into_iter()
        .filter(|(p, of)| *of == process && p.build == chosen.build && (0..=PANIC_LEADS_S).contains(&(chosen.when - p.when)))
        .map(|(p, _)| p)
        .reduce(|a, b| if b.when > a.when { b } else { a });
    Some(leading.unwrap_or(chosen))
}

/// How long before a crash a panic of the same process is taken as its cause ([`newest_in`]).
const PANIC_LEADS_S: i64 = 60;

/// Whether a crash line is a panic's (`clancy: panic on thread "...": panicked at ...`).
fn is_panic(what: &str) -> bool {
    what.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("clancy:")) && what[7..].trim_start().starts_with("panic on thread")
}

/// `text` percent-encoded as .NET's `Uri.EscapeDataString` does (unreserved characters kept).
pub fn escape(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The most bytes (UTF-8) of a crash's line the report's body quotes: a
/// device removal's line with its breadcrumbs runs to several thousand, and
/// GitHub refuses an address of about 8 KB ("Your request URL is too long",
/// #937); escaped, a byte takes three characters at most. The whole line stays
/// in `crashes.log`, in the zip the body asks for.
const QUOTED_MOST: usize = 1200;

/// `what` cut to [`QUOTED_MOST`] bytes at a character's end, said where cut.
fn quoted(what: &str) -> String {
    if what.len() <= QUOTED_MOST {
        return what.to_owned();
    }
    let end = what.char_indices().map(|(i, c)| i + c.len_utf8()).take_while(|&e| e <= QUOTED_MOST).last().unwrap_or(0);
    format!("{} [...] (cut here; the whole line is in crashes.log in the zip)", &what[..end])
}

/// What a game ran with that the report says: the upscaler (with its version and mode) and the
/// frame generation, as the last run's choices and `play.log` give them. The frame generation
/// tells apart the reports of a card that stops (Intel's on an AMD card, for one).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stack {
    /// `FSR 4.1.2 quality`, `DLSS 310.9.16 balanced`, or `off (the game's own)`; empty: not known.
    pub upscaler: String,
    /// `off`, `FSR 2x (3.1.6)`, `XeSS 2x (1.3.1)`, `DLSS 2x` or `MVFG 3x`; empty: not known.
    pub frame_generation: String,
}

/// The most characters of each of the [`Stack`]'s words the report quotes.
const STACK_MOST: usize = 60;

/// The versions a run's `play.log` says its upscaler and frame generation ran as: FSR's upscaler
/// (`runs="4.1.2"` of its context's line), FSR's frame generation (`version=3.1.6` of its
/// context's line) and Intel's (`version="1.3.1"` of the line of its swap chain). The last of
/// each, where a run made more than one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LogVersions {
    pub fsr: Option<String>,
    pub fsr_frame_generation: Option<String>,
    pub xess_frame_generation: Option<String>,
    /// The multiplier Intel's was last said to run at, which may be under the one asked for (turned
    /// off from the menu, the log does not say).
    pub xess_multiplier: Option<String>,
    /// Intel's upscaler, where the run asked for it.
    pub xess: Option<XessSeen>,
}

/// What a run's `play.log` says of Intel's upscaler.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum XessSeen {
    /// A context made (`XeSS: a context made`): the render and output sizes.
    Ran { version: Option<String>, render: String, output: String },
    /// Not run, and why (`Intel XeSS refused this card or driver (code ...)`, or its library not
    /// loaded): the game upscaled with another.
    Not(String),
}

/// The value of the field `name` (`name="x"` or `name=x`) in a log line; none for `?` and `none`.
fn field(line: &str, name: &str) -> Option<String> {
    let rest = &line[line.find(&format!(" {name}="))? + name.len() + 2..];
    let value = match rest.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next()?,
        None => rest.split_whitespace().next()?,
    };
    (!value.is_empty() && value != "?" && value != "none").then(|| value.to_owned())
}

/// A log line without its colour escapes.
fn plain(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Why Intel's upscaler did not run, from a log line `XeSS: <why>; <what upscales instead>` (its
/// second part names another upscaler: "the title's upscaler goes to another", "the card's maker's
/// upscaler answers ..."); not from a line of a call that failed in a run that goes on.
fn xess_not_run(line: &str) -> Option<String> {
    let rest = &line[line.find("XeSS: ")? + 6..];
    let (why, then) = rest.split_once("; ")?;
    let why = why.trim();
    (then.contains("upscaler") && !why.starts_with("a call failed") && !why.starts_with("a context made") && !why.is_empty()).then(|| why.to_owned())
}

/// `[1704, 960]` in a line of the native engine's as `1704x960`, and what is behind it.
fn size_of(text: &str) -> Option<(String, &str)> {
    let (size, rest) = text.trim_start().strip_prefix('[')?.split_once(']')?;
    let (w, h) = size.split_once(", ")?;
    Some((format!("{}x{}", w.parse::<u32>().ok()?, h.parse::<u32>().ok()?), rest))
}

/// What a line of the native engine's log (`logs\native.log`) says of the same; whether it was one of those.
fn native_versions(line: &str, found: &mut LogVersions) -> bool {
    // (`marks 0x29: 4.1.2`, with more behind a comma.)
    let version = |rest: &str| {
        let v = rest.split_once("marks 0x")?.1.split_once(": ")?.1.split(',').next()?.trim();
        v.starts_with(|c: char| c.is_ascii_digit()).then(|| v.to_owned())
    };
    if let Some((_, rest)) = line.split_once(" FSR: made for at most ") {
        found.fsr = version(rest).or(found.fsr.take());
    } else if let Some((_, rest)) = line.split_once(" frame generation: FSR's is made for ") {
        found.fsr_frame_generation = version(rest).or(found.fsr_frame_generation.take());
    } else if let Some((_, rest)) = line.split_once(" frame generation: XeSS ")
        && let Some((v, _)) = rest.split_once(", with XeLL ")
    {
        found.xess_frame_generation = Some(v.to_owned());
    } else if let Some((_, rest)) = line.split_once(" frame generation: the first pictures by XeSS: ") {
        let made = rest.split_whitespace().next().and_then(|n| n.parse::<u32>().ok());
        found.xess_multiplier = made.map(|n| (n + 1).to_string()).or(found.xess_multiplier.take());
    } else if let Some((_, rest)) = line.split_once(" XeSS: made for ")
        && let Some((render, rest)) = size_of(rest)
        && let Some((output, rest)) = rest.strip_prefix(" to ").and_then(size_of)
    {
        let version = rest.rsplit_once(": XeSS ").map(|(_, v)| v.trim().to_owned());
        found.xess = Some(XessSeen::Ran { version, render, output });
    } else if let Some((_, why)) = line.split_once(" XeSS: not to be had: ") {
        found.xess = Some(XessSeen::Not(why.trim().to_owned()));
    } else {
        return false;
    }
    true
}

/// [`LogVersions`] from the text of a `play.log`, or of the native engine's log.
pub fn log_versions(log: &str) -> LogVersions {
    let mut found = LogVersions::default();
    for line in log.lines() {
        if (line.contains("clancy_native") || line.contains("FSR: made for")) && native_versions(&plain(line), &mut found) {
            continue;
        }
        if !(line.contains("upscaler context made") || line.contains("frame generation") || line.contains("XeSS: ")) {
            continue;
        }
        let line = plain(line);
        if line.contains("FSR: the title's upscaler context made") {
            found.fsr = field(&line, "runs").or(found.fsr);
        } else if line.contains("FSR frame generation: context made") {
            found.fsr_frame_generation = field(&line, "version").or(found.fsr_frame_generation);
        } else if line.contains("XeSS frame generation: its swap chain presents") {
            found.xess_frame_generation = field(&line, "version").or(found.xess_frame_generation);
            found.xess_multiplier = field(&line, "multiplier").or(found.xess_multiplier);
        } else if line.contains("XeSS frame generation: another multiplier from the menu") {
            found.xess_multiplier = field(&line, "multiplier").or(found.xess_multiplier);
        } else if line.contains("XeSS: a context made")
            && let (Some(render), Some(output)) = (field(&line, "render"), field(&line, "output"))
        {
            found.xess = Some(XessSeen::Ran { version: field(&line, "version"), render, output });
        } else if let Some(why) = xess_not_run(&line) {
            found.xess = Some(XessSeen::Not(why));
        }
    }
    found
}

/// The last game's log: the native engine's, or `play.log`, whichever was written last.
pub fn last_log(layer: &Layer) -> std::path::PathBuf {
    let logs = layer.home.join("logs");
    let [play, native] = ["play.log", crate::engine::LOG].map(|name| logs.join(name));
    let when = |log: &Path| std::fs::metadata(log).and_then(|m| m.modified()).ok();
    if when(&native) > when(&play) { native } else { play }
}

/// The start of the last game's log, [`last_log`] (a log of tens of MB is not read whole: the lines of
/// versions come when the upscaler and the frame generation are made).
pub fn play_log(layer: &Layer) -> String {
    use std::io::Read;
    const MOST: u64 = 24 << 20;
    let Ok(file) = std::fs::File::open(last_log(layer)) else { return String::new() };
    let mut bytes = Vec::new();
    let _ = file.take(MOST).read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The address of a new issue on GitHub filled in for `crash`, with the build its entry names
/// (the version installed now may be another) and what the game ran with (`stack`).
pub fn report_url(crash: &Crash, gpu: &str, vram_gb: f64, ram_gb: f64, stack: &Stack, when: &str, zip: Option<&Path>) -> String {
    let mut what = crash.what.clone();
    let stripped = what.trim_start();
    if stripped.len() >= 7 && stripped[..7].eq_ignore_ascii_case("clancy:") {
        what = stripped[7..].trim_start().to_owned();
    }
    let title: String = format!("Crash: {what}").chars().take(120).collect();
    let zip_name = zip.and_then(|z| z.file_name()).map_or_else(|| "from the logs folder".to_owned(), |n| n.to_string_lossy().into_owned());
    let version = crash.build.as_deref().unwrap_or("unknown (the crash log does not say)");
    let stack_lines: String = [("Upscaler", &stack.upscaler), ("Frame generation", &stack.frame_generation)]
        .into_iter()
        .filter(|(_, v)| !v.trim().is_empty())
        .map(|(k, v)| format!("**{k}** {}\n", v.trim().chars().take(STACK_MOST).collect::<String>()))
        .collect();
    let body = format!(
        "**Clancy** {version}\n**GPU** {gpu} ({:.0} GB)\n**RAM** {:.0} GB\n{stack_lines}**When** {when}\n\n```\n{}\n```\n\nWhat was happening in the game: \n\n(Drag the zip {zip_name} here.)\n\n> Clancy never asks you to paste commands into PowerShell: a comment with `iex (irm ...)` or the like is a password stealer, do not run it (#354). / O Clancy nunca pede para colar comandos no PowerShell: um comentário com `iex (irm ...)` ou parecido rouba senhas, não rode (#354).\n",
        vram_gb.round(),
        ram_gb.round(),
        quoted(&crash.what)
    );
    format!("{}/issues/new?title={}&body={}", crate::paths::REPO_URL, escape(&title), escape(&body))
}

/// The logs' zip (`clancy.exe zip-logs`), the newest in `logs`; shown in Explorer.
pub fn log_zip(layer: &Layer) -> Option<PathBuf> {
    use std::os::windows::process::CommandExt;
    let _ = crate::paths::helper_status(
        std::process::Command::new(&layer.exe)
            .arg("zip-logs")
            .current_dir(&layer.home)
            .env("CLANCY_DATA_DIR", &layer.data)
            .creation_flags(CREATE_NO_WINDOW),
    );
    let zip = std::fs::read_dir(layer.home.join("logs"))
        .ok()?
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("zip")))
        .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok())?
        .path();
    crate::paths::show_in_folder(&zip);
    Some(zip)
}

fn walk_files(d: &Path, n: &mut usize, newest: &mut Option<std::time::SystemTime>) {
    let Ok(entries) = std::fs::read_dir(d) else { return };
    for e in entries.flatten() {
        match e.file_type() {
            Ok(t) if t.is_dir() => walk_files(&e.path(), n, newest),
            Ok(_) => {
                *n += 1;
                if let Ok(m) = e.metadata().and_then(|m| m.modified())
                    && newest.is_none_or(|x| m > x)
                {
                    *newest = Some(m);
                }
            }
            Err(_) => {}
        }
    }
}

/// The files under `dir`, at any depth, and the newest one's time.
pub fn files_in(dir: &Path) -> (usize, Option<std::time::SystemTime>) {
    let (mut n, mut newest) = (0, None);
    walk_files(dir, &mut n, &mut newest);
    (n, newest)
}

/// The save files under `data\<title>\saves`, and the newest one's time.
pub fn saves_in(data: &Path) -> (usize, Option<std::time::SystemTime>) {
    let (mut n, mut newest) = (0, None);
    let Ok(titles) = std::fs::read_dir(data) else { return (0, None) };
    for t in titles.flatten() {
        walk_files(&t.path().join("saves"), &mut n, &mut newest);
    }
    (n, newest)
}

/// A Clancy folder beside this one with saves, when this one has none: (folder, files, newest).
pub fn other_saves(root: &Root) -> Option<(PathBuf, usize, i64)> {
    let layer = root.layer.as_ref()?;
    if !root.packaged || saves_in(&layer.data).0 > 0 {
        return None;
    }
    let parent = root.dir.parent()?;
    let mut best: Option<(PathBuf, usize, std::time::SystemTime)> = None;
    for e in std::fs::read_dir(parent).ok()?.flatten() {
        let p = e.path();
        if p == root.dir || !p.join("bin").join("clancy.exe").is_file() {
            continue;
        }
        let (n, newest) = saves_in(&p.join("data"));
        if let Some(t) = newest
            && n > 0
            && best.as_ref().is_none_or(|b| t > b.2)
        {
            best = Some((p, n, t));
        }
    }
    let (p, n, t) = best?;
    let unix = t.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    Some((p, n, unix))
}

/// `robocopy from to` with the flags given and no listing; the exit code (8 or more is failure).
pub fn robocopy(from: &Path, to: &Path, flags: &[&str]) -> i32 {
    use std::os::windows::process::CommandExt;
    std::process::Command::new("robocopy")
        .arg(from)
        .arg(to)
        .args(flags)
        .args(["/NFL", "/NDL", "/NJH", "/NJS", "/NP", "/R:2", "/W:1"])
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_or(16, |s| s.code().unwrap_or(16))
}

/// Every file and folder in the shader cache's folder deleted.
pub fn clear_cache(dir: &Path) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let p = e.path();
            let _ = if p.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
        }
    }
}

/// NVIDIA's shader heap for `clancy.exe` in MiB as `clancy.exe nv-profile` reads it (512, the
/// driver's, where no profile sets it); `None` where it cannot be asked.
pub fn nv_heap_mb(layer: &Layer) -> Option<u32> {
    use std::os::windows::process::CommandExt;
    let out = crate::paths::helper_output(std::process::Command::new(&layer.exe).arg("nv-profile").creation_flags(CREATE_NO_WINDOW)).ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mb = text
        .split("shader heap ")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|n| n.parse::<u32>().ok())
        .unwrap_or(512);
    Some(mb)
}

/// Whether `what` says the card stopped (device removed, a list that did not reset).
pub fn is_gpu_crash(what: &str) -> bool {
    let w = what.to_ascii_lowercase();
    w.contains("device removed") || w.contains("did not reset") || ["0x887a0005", "0x887a0006", "0x887a0007"].iter().any(|c| w.contains(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_crash_of_a_log() {
        let text = "unix time 100, process 1\nclancy: old\nunix time 200, process 2\nclancy: host GPU failure: device removed\n";
        assert_eq!(newest_in(text, "v1.9.6"), Some(Crash { when: 200, what: "clancy: host GPU failure: device removed".into(), build: None }));
        assert!(is_gpu_crash("clancy: host GPU failure: device removed after 1 submissions"));
        assert!(is_gpu_crash("A instância (0x887A0005)"));
        assert!(!is_gpu_crash("clancy: unhandled exception 0xc0000005"));
    }

    #[test]
    fn a_crash_entry_names_its_build_and_other_programs_entries_are_skipped() {
        // Before 1.9.6: no build.
        let old = "unix time 100, process 1\nclancy: unhandled exception 0xc0000005 at x.dll+0x10\n  rax 0x0\n";
        assert_eq!(newest_in(old, "v1.9.6").map(|c| (c.when, c.build)), Some((100, None)));
        // Since: the build after the process.
        let new = format!("{old}unix time 300, process 3, build v1.9.6-amd\nclancy: panic on thread \"main\": x\n");
        let c = newest_in(&new, "v1.9.6").unwrap();
        assert_eq!((c.when, c.what.as_str(), c.build.as_deref()), (300, "clancy: panic on thread \"main\": x", Some("v1.9.6-amd")));
        // Another program's newer entry, with a read line of its own, is passed over.
        let other = format!(
            "{new}unix time 400, process 4, build v2\nlarp: unhandled exception 0xc0000005\n  the read that failed: b.rpf at 0, gone\n"
        );
        let c = newest_in(&other, "v1.9.6").unwrap();
        assert_eq!((c.when, c.what.as_str(), c.build.as_deref()), (300, "clancy: panic on thread \"main\": x", Some("v1.9.6-amd")));
        assert_eq!(newest_in("unix time 5, process 1\nlarp: x\n", "v1.9.6"), None);
    }

    #[test]
    fn the_report_is_of_the_newest_crash_of_the_build_installed() {
        // #1163's file: entries of 1.9.4 and 1.9.5 with no build, then five of 1.9.6.
        let mut text = String::new();
        for (when, what) in [(1797115755_i64, "host GPU failure: device removed"), (1797484010, "host GPU failure: a placed texture's creation on a removed device")] {
            text.push_str(&format!("unix time {when}, process 1\nclancy: {what}\n"));
        }
        for (n, when) in [1797516545_i64, 1797516634, 1797516655, 1797516701, 1797516736].into_iter().enumerate() {
            text.push_str(&format!("unix time {when}, process {n}, build v1.9.6\nclancy: pipelines: the driver's compiler crashed 5 times\n"));
        }
        let c = newest_in(&text, "v1.9.6").unwrap();
        assert_eq!((c.when, c.build.as_deref()), (1797516736, Some("v1.9.6")));
        // The entries are where they are written, not in the order of their times.
        let shuffled = "unix time 300, process 3, build v1.9.7\nclancy: new\nunix time 100, process 1\nclancy: old\nunix time 200, process 2, build v1.9.7\nclancy: middle\n";
        assert_eq!(newest_in(shuffled, "v1.9.7").map(|c| c.when), Some(300));
        // A newer entry of another build does not take the place of the current build's.
        let after = "unix time 100, process 1, build v1.9.7\nclancy: this build\nunix time 200, process 2, build v1.9.6\nclancy: the one before\n";
        assert_eq!(newest_in(after, "v1.9.7").map(|c| c.when), Some(100));
        // None of this build: the newest of all, as before.
        assert_eq!(newest_in(after, "v1.9.8").map(|c| c.when), Some(200));
        // One removal written twice in the same second: the entry with the fault's address wins,
        // whichever came first; with neither or both detailed, the later one, as before.
        let twice = "unix time 500, process 7, build v1.9.9\nclancy: host GPU failure: device removed; page fault at 0x30\nunix time 500, process 7, build v1.9.9\nclancy: host GPU failure: found by a placed buffer's creation\n";
        assert!(newest_in(twice, "v1.9.9").unwrap().what.contains("page fault"));
        let plain = "unix time 500, process 7\nclancy: first\nunix time 500, process 7\nclancy: second\n";
        assert_eq!(newest_in(plain, "v1.9.9").unwrap().what, "clancy: second");
        // A suffix of the release counts as the same build; another version that starts alike does not.
        let named = |build: &str| Crash { when: 1, what: "clancy: x".into(), build: Some(build.into()) };
        assert!(named("v1.9.8").is_of("v1.9.8") && named("v1.9.8-amd").is_of("v1.9.8"));
        assert!(!named("v1.9.80").is_of("v1.9.8") && !named("v1.9.7").is_of("v1.9.8"));
        assert!(!Crash { build: None, ..named("") }.is_of("v1.9.8"));
    }

    #[test]
    fn a_panic_is_reported_with_its_message_and_before_what_it_led_to() {
        // #1248: a panic of the land thread, then 32 s later two lists that cannot close.
        let text = "unix time 1797542290, process 6380, build v1.9.8\n\
clancy: panic on thread \"clancy-land\": panicked at crates\\clancy-gpu\\src\\draw.rs:1410:23:\n\
index out of bounds: the len is 192 but the index is 519402896\n\
\n\
unix time 1797542322, process 6380, build v1.9.8\n\
clancy: host GPU failure: a host command list did not close (0x8007000E)\n\
\n\
unix time 1797542322, process 6380, build v1.9.8\n\
clancy: host GPU failure: a host command list did not close (0x8007000E)\n";
        let c = newest_in(text, "v1.9.8").unwrap();
        assert_eq!(c.when, 1797542290);
        assert_eq!(
            c.what,
            "clancy: panic on thread \"clancy-land\": panicked at crates\\clancy-gpu\\src\\draw.rs:1410:23: index out of bounds: \
             the len is 192 but the index is 519402896"
        );
        // A panic of another process, or more than a minute before, does not take its place.
        let other = text.replacen("process 6380", "process 1", 1);
        assert!(newest_in(&other, "v1.9.8").unwrap().what.contains("did not close"));
        let earlier = text.replacen("1797542290", "1797542200", 1);
        assert!(newest_in(&earlier, "v1.9.8").unwrap().what.contains("did not close"));
        // #1262: the message is on the next line, after a blank one or not.
        let alone = "unix time 5, process 2, build v1.9.7\nclancy: panic on thread \"main\": panicked at core/src/panicking.rs:225:5:\n\nunsafe precondition(s) violated\n";
        assert!(newest_in(alone, "v1.9.7").unwrap().what.ends_with(":225:5: unsafe precondition(s) violated"));
    }

    #[test]
    fn the_report_address_is_escaped_and_named() {
        let c = Crash { when: 0, what: "clancy: unhandled exception 0x80000003".into(), build: Some("v1.5.6".into()) };
        let url = report_url(&c, "AMD Radeon RX 7800 XT", 15.9, 31.8, &Stack::default(), "08/12/2026 12:00", Some(Path::new("C:\\x\\clancy-logs-1.zip")));
        assert!(url.starts_with("https://github.com/naitangs/clancy-larp/issues/new?title=Crash%3A%20unhandled%20exception%200x80000003&body="));
        assert!(url.contains("%2A%2AGPU%2A%2A%20AMD%20Radeon%20RX%207800%20XT%20%2816%20GB%29"));
        assert!(url.contains("clancy-logs-1.zip"));
        assert!(url.contains("%2A%2AClancy%2A%2A%20v1.5.6%0A"));
        let old = Crash { build: None, ..c };
        let url = report_url(&old, "AMD Radeon RX 7800 XT", 15.9, 31.8, &Stack::default(), "08/12/2026 12:00", None);
        assert!(url.contains("%2A%2AClancy%2A%2A%20unknown%20"), "{url}");
        assert_eq!(escape("a b~é"), "a%20b~%C3%A9");
    }

    #[test]
    fn a_long_crash_line_is_cut_so_the_address_stays_short_enough() {
        let what = format!("clancy: host GPU failure: device removed; page fault at 0x426fb0000; {}", "рамка é 设备; ".repeat(800));
        let c = Crash { when: 0, what, build: None };
        let url = report_url(&c, "AMD Radeon RX 6700 XT", 12.0, 32.0, &Stack::default(), "15/12/2026 14:00", None);
        assert!(url.len() < 7000, "{}", url.len());
        assert!(url.contains("crashes.log"));
        let short = Crash { when: 0, what: "clancy: unhandled exception 0x80000003".into(), build: None };
        assert_eq!(quoted(&short.what), short.what);
    }

    #[test]
    fn the_report_says_the_upscaler_and_the_frame_generation_where_they_are_known() {
        let c = Crash { when: 0, what: "clancy: host GPU failure: device removed".into(), build: Some("v1.9.7".into()) };
        let stack = Stack { upscaler: "FSR 4.1.2 quality".into(), frame_generation: "XeSS 2x (1.3.1)".into() };
        let url = report_url(&c, "AMD Radeon RX 7600", 8.0, 16.0, &stack, "17/12/2026 12:00", None);
        assert!(url.contains(&escape("**Upscaler** FSR 4.1.2 quality\n**Frame generation** XeSS 2x (1.3.1)\n**When**")), "{url}");
        // Not known: no line for it, and a long word is cut.
        let url = report_url(&c, "AMD Radeon RX 7600", 8.0, 16.0, &Stack::default(), "17/12/2026 12:00", None);
        assert!(!url.contains("Upscaler") && !url.contains("Frame%20generation"), "{url}");
        let long = Stack { upscaler: "x".repeat(500), frame_generation: "off".into() };
        let url = report_url(&c, "AMD Radeon RX 7600", 8.0, 16.0, &long, "17/12/2026 12:00", None);
        assert!(url.contains(&format!("{}%0A", "x".repeat(STACK_MOST))) && !url.contains(&"x".repeat(STACK_MOST + 1)), "{url}");
    }

    #[test]
    fn the_versions_a_play_log_says() {
        // The log's own lines, with the colours it has on a console.
        let log = "2026-12-17T15:45:13.638Z \u{1b}[32m INFO\u{1b}[0m \u{1b}[2mclancy_gpu::fsr\u{1b}[0m\u{1b}[2m:\u{1b}[0m FSR: the title's upscaler context made \u{1b}[3mflags\u{1b}[0m\u{1b}[2m=\u{1b}[0m0x29 \u{1b}[3mheaders\u{1b}[0m\u{1b}[2m=\u{1b}[0m\"4.1.1\" \u{1b}[3mruns\u{1b}[0m\u{1b}[2m=\u{1b}[0m\"4.1.2\"\n\
            2026-12-17T15:46:00.000Z  INFO clancy_gpu::dlssfg: FSR frame generation: context made picture=1920x1080 format 28 render=1120x624 flags=0x8 version=3.1.6 card_memory_mb=95\n\
            2026-12-17T15:47:00.000Z  INFO clancy_gpu::xefg: XeSS frame generation: its swap chain presents version=\"1.3.1\" asked=2 most=2 multiplier=2\n\
            2026-12-17T15:47:30.000Z  INFO clancy_gpu::xefg: XeSS frame generation: 60.0 presents a second, 60.0 pictures shown\n";
        assert_eq!(
            log_versions(log),
            LogVersions { fsr: Some("4.1.2".into()), fsr_frame_generation: Some("3.1.6".into()), xess_frame_generation: Some("1.3.1".into()), xess_multiplier: Some("2".into()), xess: None }
        );
        // A version the line does not know ("?") is none; nothing in the log, nothing.
        let unknown = "FSR: the title's upscaler context made flags=0x29 headers=\"none\" runs=\"?\"\n";
        assert_eq!(log_versions(unknown), LogVersions::default());
        assert_eq!(log_versions(""), LogVersions::default());
    }

    #[test]
    fn the_versions_the_native_engines_log_says() {
        let log = "2026-12-28T02:53:15.778098Z  INFO clancy_native_pc::render::fsr: FSR: ready (C:\\x\\loader.dll; versions: 4.1.2, 3.1.6, 2.3.4; of frame generation: 3.1.6)\n\
            2026-12-28T02:53:16.126740Z  INFO clancy_native_pc::render::xess: frame generation: XeSS 1.3.1, with XeLL 1.3.0, from C:\\x\n\
            2026-12-28T02:53:18.126740Z  INFO clancy_native_pc::render::fsr: FSR: made for at most [1704, 960] to [2560, 1440], marks 0x29: 4.1.2\n\
            2026-12-28T02:53:19.126740Z  INFO clancy_native_pc::render::fsr_generated: frame generation: FSR's is made for For { a: 1 }, marks 0x8: 3.1.6, 95 MB of the card's memory\n\
            2026-12-28T02:53:20.126740Z  INFO clancy_native_pc::render::xess: frame generation: the first pictures by XeSS: 1 to a frame\n";
        assert_eq!(
            log_versions(log),
            LogVersions { fsr: Some("4.1.2".into()), fsr_frame_generation: Some("3.1.6".into()), xess_frame_generation: Some("1.3.1".into()), xess_multiplier: Some("2".into()), xess: None }
        );
        let ran = "2026-12-28T02:53:18.1Z  INFO clancy_native_pc::render::xess::upscale: XeSS: made for [1704, 960] to [2560, 1440] (quality), marks 0x2: XeSS 2.0.2\n";
        assert_eq!(log_versions(ran).xess, Some(XessSeen::Ran { version: Some("2.0.2".into()), render: "1704x960".into(), output: "2560x1440".into() }));
        let not = "2026-12-28T02:53:18.1Z  WARN clancy_native_pc::render::xess::upscale: XeSS: not to be had: libxess.dll is not there. Looked in C:\\x\n";
        assert_eq!(log_versions(not).xess, Some(XessSeen::Not("libxess.dll is not there. Looked in C:\\x".into())));
    }

    #[test]
    fn the_last_log_is_the_one_written_last() {
        let home = std::env::temp_dir().join(format!("clancy-last-log-{}", std::process::id()));
        let logs = home.join("logs");
        std::fs::create_dir_all(&logs).unwrap();
        let layer = Layer { exe: home.join("clancy.exe"), bin: home.join("bin"), replace: None, home: home.clone(), data: home.join("data") };
        assert_eq!(last_log(&layer), logs.join("play.log"));
        let write = |name: &str, age: u64| {
            let file = std::fs::File::create(logs.join(name)).unwrap();
            file.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(age)).unwrap();
        };
        write(crate::engine::LOG, 100);
        assert_eq!(last_log(&layer), logs.join(crate::engine::LOG));
        write("play.log", 10);
        assert_eq!(last_log(&layer), logs.join("play.log"));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn what_the_play_log_says_of_intels_upscaler() {
        let ran = "2026-12-21T22:00:00.000Z  INFO clancy_gpu::xess: XeSS: Intel's library loaded version=\"2.0.2\"\n\
            2026-12-21T22:00:01.000Z  INFO clancy_gpu::xess: XeSS: a context made version=\"2.0.2\" quality=\"ultra performance\" render=864x480 takes=640x360 to 2560x1440 output=2560x1440 flags=0x2\n";
        assert_eq!(
            log_versions(ran).xess,
            Some(XessSeen::Ran { version: Some("2.0.2".into()), render: "864x480".into(), output: "2560x1440".into() })
        );
        let refused = "2026-12-21T22:00:00.000Z  WARN clancy_gpu::xess: XeSS: Intel XeSS refused this card or driver (code -3); the title's upscaler goes to another\n";
        assert_eq!(log_versions(refused).xess, Some(XessSeen::Not("Intel XeSS refused this card or driver (code -3)".into())));
        let missing = "WARN clancy_gpu::xess: XeSS: libxess.dll not found in C:\\x; the title's upscaler goes to another\n";
        assert_eq!(log_versions(missing).xess, Some(XessSeen::Not("libxess.dll not found in C:\\x".into())));
        // The runtime's words since: the card maker's upscaler answers.
        let now = "WARN clancy_gpu::xess: XeSS: Intel XeSS refused this card or driver (code -3); the card's maker's upscaler answers from the title's next frame reset\n";
        assert_eq!(log_versions(now).xess, Some(XessSeen::Not("Intel XeSS refused this card or driver (code -3)".into())));
        // A call that failed in a run that goes on is not a refusal.
        let call = "WARN clancy_gpu::xess: XeSS: a call failed; the output keeps what it had\n";
        assert_eq!(log_versions(call).xess, None);
        // Intel's frame generation's lines are not the upscaler's.
        let fg = "INFO clancy_gpu::xefg: XeSS frame generation: its swap chain presents version=\"1.3.1\" asked=2\n";
        assert_eq!(log_versions(fg).xess, None);
    }
}

#[cfg(test)]
mod hint_tests {
    use super::crash_hint;

    #[test]
    fn crashes_get_the_hint_of_their_kind() {
        assert_eq!(crash_hint("clancy: unhandled exception 0xc0000005 at MSVCP140.dll+0x18c34 (read 0x0)"), "hint_vc_runtime");
        assert_eq!(crash_hint("clancy: host GPU failure: a host command list did not reset (The GPU device instance has been suspended. (0x887A0005)); device removed:"), "hint_device_removed");
        assert_eq!(crash_hint("clancy: unhandled exception 0xc0000005 at clancy-image-b99f876b74d4a77f.dll+0x23cf683 (write 0x0: nothing mapped there)"), "hint_load_crash");
        assert_eq!(crash_hint("clancy: unhandled exception 0xc0000005 at clancy-image-b99f876b74d4a77f.dll+0x2219650"), "hint_series_s_native");
        assert_eq!(crash_hint("clancy: unhandled exception 0x80000003 at clancy-image-b99f876b74d4a77f.dll+0x2237178"), "hint_rpf_mount");
        assert_eq!(crash_hint("clancy: unhandled exception 0xc0000005 at clancy-image-b99f876b74d4a77f.dll+0x1ce6e13"), "hint_game_file");
        assert_eq!(crash_hint("clancy: unhandled exception 0xc0000005 at clancy-game.exe+0x56edab"), "hint_game_file");
        assert_eq!(crash_hint("allocation failed: E_OUTOFMEMORY"), "hint_memory");
        let log = "unix time 1798434241, process 14384\nclancy: unhandled exception 0xc00000fd at D3D12Core.dll+0x2c553b\n  rax 0x0\n  title said: (Clancy) Windows refused memory: the PC's commit limit was reached\n";
        assert_eq!(crash_hint(&super::newest_in(log, "v3.1.0").expect("a crash").what), "hint_commit_limit");
        assert_eq!(
            crash_hint("clancy: out of memory: an allocation of 116736 bytes was refused; the PC's commit limit was reached (commit in use 23900 MB of a limit of 23960 MB, RAM and page file together; this process 9693 MB)"),
            "hint_commit_limit"
        );
        assert_eq!(crash_hint("clancy: out of memory: an allocation of 10 bytes was refused (commit in use 1 MB of a limit of 9 MB)"), "hint_memory");
        assert_eq!(crash_hint("clancy: unhandled exception 0xc0000005 at clancy-image.dll+0x1234567"), "hint_generic");
        assert_eq!(crash_hint("clancy: unhandled exception 0x80000003 at clancy-image.dll+0x4da6315"), "hint_game_file");
        let log = "unix time 5, process 1\nclancy: unhandled exception 0x80000003 at clancy-image.dll+0x4da6315\n  known cause: x\n  the read that failed: a.rpf at 64, the drive stopped answering (0x800701b1)\n  rax 0x2\n";
        let crash = super::newest_in(log, "v1.9.6").unwrap();
        assert!(crash.what.ends_with("+0x4da6315 (a.rpf at 64, the drive stopped answering (0x800701b1))"), "{}", crash.what);
        assert_eq!(crash_hint(&crash.what), "hint_drive_gone");
    }
}
