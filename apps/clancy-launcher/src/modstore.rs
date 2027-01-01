//! Mods from the community's catalogue, installed and removed by the Mods page: the list read
//! from PortWatch's `mods.json` (a list to find mods by, with no file nor hash of its own), the
//! repositories its tracker flags left out, each mod's file taken only from its GitHub release
//! and checked by the SHA-256 the release publishes, and only its `.dll`, `.asi` and data folders
//! copied into `mods\`. Nothing of a package is ever run.
//!
//! A mod of [`curated`] is "verified": its release, tag, files and their SHA-256 fixed here, looked
//! at without running (and tried in the game, those of [`TRIED`]).
//! Every other is "not verified": third-party code the launcher does not look at, installed only
//! when the player says so.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::json::{self, Value};
use crate::update::Progress;

pub const CATALOG_URL: &str = "https://portwatch-vi.xyz/data/mods.json";
pub const TRACKER_URL: &str = "https://portwatch-vi.xyz/data/tracker.json";
/// The catalogue's name of Clancy's build in a mod's `works` (an id only).
const CLANCY_BUILD: &str = "clancy-larp";
/// The most bytes of a mod's file.
const ASSET_MOST: u64 = 200 << 20;
/// The most files and bytes a package may put into `mods\`.
const FILES_MOST: usize = 20_000;
const BYTES_MOST: u64 = 1024 << 20;
const LOCAL_ARCHIVE_MOST: u64 = 1024 << 20;

/// A mod verified by Clancy ([`curated`]): its release fixed by tag and SHA-256 (the file is the
/// release's asset of that digest), its folder in the package, the mod it needs, each file it puts
/// under `mods\` with its SHA-256, and the lines of its settings written at install.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Curated {
    pub id: String,
    pub repo: String,
    pub tag: String,
    pub sha256: String,
    /// Its folder in the package (`mods/`, or none: its top).
    pub root: String,
    pub needs: Option<String>,
    /// Each file (`/` between folders) and its SHA-256.
    pub files: Vec<(String, String)>,
    /// A file's member in the package where it is not the root and its path (the loader's mods,
    /// under `vise/`): `(its path, the member)`.
    pub members: Vec<(String, String)>,
    /// Its files and SHA-256 fixed, but not verified: shown and asked as any other mod not verified.
    pub unverified: bool,
    /// Each settings file (`/` between folders) and a line of it (`key=value`, `key = value`, or
    /// [`EMPTY`] for an empty file).
    pub cfg: Vec<(String, String)>,
}

/// A curated settings line that makes an empty file (a mod's switch by a file's being there).
pub const EMPTY: &str = "<empty>";

/// The curated list, kept in the launcher (`assets/mods-curated.txt`).
const CURATED: &str = include_str!("../assets/mods-curated.txt");

/// [`Curated`] from the list's text: `mod|id|repo|tag|-|sha256|root|needs`, `file|id|path|sha256|bytes`,
/// `cfg|id|file|line`. A path that leaves `mods\` is not taken.
pub fn read_curated(text: &str) -> Vec<Curated> {
    let mut out: Vec<Curated> = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let f: Vec<&str> = line.split('|').collect();
        match f.as_slice() {
            ["mod", id, repo, tag, _, sha, root, needs] if is_sha(sha) => out.push(Curated {
                id: (*id).to_owned(),
                repo: (*repo).to_owned(),
                tag: (*tag).to_owned(),
                sha256: sha.to_ascii_uppercase(),
                root: if *root == "/" { String::new() } else { (*root).to_owned() },
                needs: (*needs != "-").then(|| (*needs).to_owned()),
                ..Curated::default()
            }),
            ["file", id, path, sha, _, member @ ..] if is_sha(sha) && member.len() <= 1 => {
                let rel = path.replace('\\', "/");
                if let Some(c) = out.iter_mut().find(|c| c.id == *id)
                    && safe_rel(&rel)
                {
                    if let Some(m) = member.first().filter(|m| safe_rel(m)) {
                        c.members.push((rel.clone(), (*m).to_owned()));
                    }
                    c.files.push((rel, sha.to_ascii_uppercase()));
                }
            }
            ["unverified", id] => {
                if let Some(c) = out.iter_mut().find(|c| c.id == *id) {
                    c.unverified = true;
                }
            }
            ["cfg", id, file, cfg] => {
                let rel = file.replace('\\', "/");
                if let Some(c) = out.iter_mut().find(|c| c.id == *id)
                    && safe_rel(&rel)
                {
                    c.cfg.push((rel, (*cfg).to_owned()));
                }
            }
            _ => {}
        }
    }
    out
}

/// The verified mods.
pub fn curated() -> &'static [Curated] {
    static LIST: std::sync::OnceLock<Vec<Curated>> = std::sync::OnceLock::new();
    LIST.get_or_init(|| read_curated(CURATED))
}

/// Whether the mod `id` runs by the ViceHook script engine (it ships the engine's library, or needs
/// a mod that does, as VISE and Kerosene and those on them): its cost is said on its card.
pub fn runs_scripts(id: &str) -> bool {
    let mut at = curated_of(id);
    for _ in 0..8 {
        let Some(c) = at else { return false };
        if c.files.iter().any(|(f, _)| f.rsplit(['/', '\\']).next().is_some_and(|n| n.eq_ignore_ascii_case(crate::mods::SCRIPT_ENGINE))) {
            return true;
        }
        at = c.needs.as_deref().and_then(curated_of);
    }
    false
}

pub fn curated_of(id: &str) -> Option<&'static Curated> {
    curated().iter().find(|c| c.id == id)
}

/// Verified mods tried in the game with Clancy; the others were looked at without running.
pub const TRIED: [&str; 1] = ["kerosene"];

/// Keys two mods both take: `(a mod, another, the key)`, said where both are installed.
pub const CLASHES: [(&str, &str, &str); 2] = [("gta-vi-achievements", "kerosene", "F11"), ("vicex", "kerosene", "F4")];

/// A verified mod's own keys before the launcher's: a key still at one of these is set to the
/// curated one (a key the player chose stays).
const MOD_DEFAULTS: [(&str, &str, &str); 6] = [
    ("kerosene", "menu_key", "F7"),
    ("kerosene", "clean_key", "F8"),
    ("kerosene", "ghost_key", "F9"),
    ("kerosene", "noclip_key", "F5"),
    ("modmee-character-editor", "editor_key", "F5"),
    ("vise", "reload_key", "Insert"),
];

/// What marks a file of code put back, among an install's lines for the page.
pub const RESTORED: &str = "\u{1}";

/// A mod's own note, said where it is offered and asked for: `(id, text key)`.
pub const NOTES: [(&str, &str); 2] = [("gta-6-custom-radio-station", "mcat_note_radio"), ("leonida-exchange", "mcat_note_f10")];

/// Mods never offered: a threat found in their package by the antivirus (22/12/2026).
const BLOCKED: [&str; 1] = ["menyoo-dx12"];
/// The same, by repository (lower case).
const BLOCKED_REPOS: [&str; 1] = ["joeplenty/menyoo-dx12"];
/// Mods the curated list's look found to run on [`UNSUPPORTED_LOADER`] though their words say so
/// in no way the catalogue's reader takes (22/12/2026).
const ON_LOADER: [&str; 6] = ["modmee-character-editor", "no-honor", "leonida-exchange", "extendedshops", "gta-6-custom-radio-station", "vice-living"];

/// The loader the mods that need it run on: it starts only through a proxy of Windows' input
/// library, which Clancy never installs, so they are shown as not running here.
const UNSUPPORTED_LOADER: &str = "vise";

/// Mods whose work the launcher does itself (the unlock of the Ultimate and Vice City content, its
/// Store page's): shown, never installed.
const REDUNDANT: [&str; 2] = ["ultimate-unlocker", "ultimate-edition-gta"];

/// Files never copied from a package, at any depth: Windows' own libraries that a mod would take
/// the place of (a proxy loads it twice, beside Clancy's own loading), and SDL3, Clancy's.
const NEVER_NAMES: [&str; 10] = ["winmm.dll", "version.dll", "dinput8.dll", "dxgi.dll", "d3d12.dll", "d3d11.dll", "d3d9.dll", "dsound.dll", "opengl32.dll", "sdl3.dll"];
/// Kinds of file never copied: what runs (programs, installers, scripts) and shortcuts.
const NEVER_KINDS: [&str; 17] = ["exe", "bat", "cmd", "ps1", "psm1", "sh", "vbs", "vbe", "js", "msi", "com", "scr", "lnk", "reg", "hta", "jar", "py"];

/// The libraries whose name in a mod's file says it may use the network.
const NETWORK_LIBS: [&str; 5] = ["ws2_32.dll", "winhttp.dll", "wininet.dll", "urlmon.dll", "websocket.dll"];

/// A mod of the catalogue.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub repo: String,
    pub category: String,
    pub description: String,
    pub licence: String,
    /// The release the catalogue saw last (a hint: the release itself is read when installing).
    pub tag: String,
    /// Clancy's players who said it works, of those who tried.
    pub works: (u32, u32),
    /// It says it uses the network (a multiplayer mod, an update check).
    pub network_said: bool,
    pub verified: bool,
    pub redundant: bool,
    /// It runs on a loader Clancy does not start ([`UNSUPPORTED_LOADER`]).
    pub incompatible: bool,
}

/// Whether `word` is in `text` as a word of its own (no letter nor digit touching it).
fn has_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + word.len()..].chars().next();
        !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
    })
}

/// The repositories PortWatch's tracker flags (copies, lures, clone networks), lower case.
pub fn flagged(tracker: &str) -> HashSet<String> {
    let Some(v) = json::parse(tracker) else { return HashSet::new() };
    v.get("flagged").list().iter().flat_map(|g| g.get("members").list()).filter_map(Value::text).map(str::to_ascii_lowercase).collect()
}

/// The catalogue's mods that may be installed from here: on GitHub, not gone nor archived, not a
/// launcher, not flagged; verified first, then by name.
pub fn catalog(mods: &str, flagged: &HashSet<String>, vise: bool) -> Option<Vec<Entry>> {
    let v = json::parse(mods)?;
    let mut out: Vec<Entry> = v
        .get("mods")
        .list()
        .iter()
        .filter_map(|m| {
            let id = m.get("id").text()?.to_owned();
            let repo = m.get("repo").text()?.to_owned();
            let gh = m.get("gh");
            let category = m.get("category").text().unwrap_or("").to_owned();
            let github = !m.get("forge").truthy();
            let valid_repo = repo.split('/').count() == 2 && repo.chars().all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c)) && !repo.contains("..");
            if !github || !valid_repo || m.get("hidden").truthy() || gh.get("archived").truthy() || category == "launchers" || flagged.contains(&repo.to_ascii_lowercase()) || BLOCKED.contains(&id.as_str()) || BLOCKED_REPOS.contains(&repo.to_ascii_lowercase().as_str()) {
                return None;
            }
            let description = gh.get("description").text().or_else(|| gh.get("lead").text()).unwrap_or("").to_owned();
            let works = m.get("works").list().iter().filter(|w| w.get("build").text() == Some(CLANCY_BUILD)).fold((0, 0), |(y, n), w| {
                (y + w.get("yes").number().unwrap_or(0.0) as u32, n + w.get("n").number().unwrap_or(0.0) as u32)
            });
            let said = format!("{} {}", description, gh.get("lead").text().unwrap_or("")).to_ascii_lowercase();
            let on_loader = id == UNSUPPORTED_LOADER || ON_LOADER.contains(&id.as_str()) || has_word(&said, UNSUPPORTED_LOADER);
            let network_said = category == "multiplayer" || ["online", "multiplayer", "co-op", "network", "update check", "internet", "server"].iter().any(|w| said.contains(w));
            Some(Entry {
                verified: curated().iter().any(|c| c.id == id && !c.unverified && c.repo.eq_ignore_ascii_case(&repo)),
                redundant: REDUNDANT.contains(&id.as_str()),
                name: m.get("name").text().unwrap_or(&id).to_owned(),
                id,
                repo,
                category,
                description,
                licence: gh.get("licence").text().unwrap_or("").to_owned(),
                tag: gh.get("release").get("tag").text().unwrap_or("").to_owned(),
                works,
                network_said,
                incompatible: on_loader,
            })
        })
        .collect();
    // What runs on VISE. A mod of the curated list runs on it only where the list says so (VISE itself,
    // a mod that needs it): offered where this clancy.exe starts VISE; any other of the list (whose words
    // may name VISE, "VISE: recommended") on any clancy.exe. A mod not of the list whose words or needs
    // name VISE is never offered (its files are not known).
    let on_loader: Vec<bool> = out.iter().map(|e| e.incompatible || needs(e, &out).iter().any(|n| n == UNSUPPORTED_LOADER)).collect();
    for (e, no) in out.iter_mut().zip(on_loader) {
        e.incompatible = match curated().iter().find(|c| c.id == e.id && c.repo.eq_ignore_ascii_case(&e.repo)) {
            Some(c) => (c.id == UNSUPPORTED_LOADER || c.needs.as_deref() == Some(UNSUPPORTED_LOADER)) && !vise,
            None => no,
        };
    }
    out.sort_by(|a, b| b.verified.cmp(&a.verified).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    Some(out)
}

/// A release's file: its name, address and size, and the SHA-256 the release publishes for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    pub url: String,
    pub size: u64,
    pub sha256: Option<String>,
}

/// A mod's release as GitHub gives it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub assets: Vec<Asset>,
}

/// Whether a curated mod may be updated past its pinned curated tag using GitHub's latest release.
/// Mods on the VISE loader stay pinned to their verified manifest for safety.
pub fn can_update_past_curated(id: &str) -> bool {
    if id == UNSUPPORTED_LOADER {
        return false;
    }
    match curated_of(id) {
        Some(c) => {
            c.needs.as_deref() != Some(UNSUPPORTED_LOADER)
                && !c.files.iter().any(|(f, _)| f.to_ascii_lowercase().starts_with("vise/"))
        }
        None => true,
    }
}

/// Parses a semver-like release tag into numeric components and an optional lowercase pre-release.
fn parse_semver(tag: &str) -> Option<(Vec<u64>, Option<String>)> {
    let s = tag.trim();
    let s = s.strip_prefix('v').or_else(|| s.strip_prefix('V')).unwrap_or(s);
    if s.is_empty() {
        return None;
    }
    let (core, pre) = match s.split_once('-') {
        Some((c, p)) => (c, (!p.trim().is_empty()).then(|| p.trim().to_ascii_lowercase())),
        None => (s, None),
    };
    let mut nums = Vec::new();
    for part in core.split('.') {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        nums.push(part.parse::<u64>().ok()?);
    }
    (!nums.is_empty()).then_some((nums, pre))
}

/// Returns `true` when `candidate` is strictly newer than `installed` (never offers downgrades
/// when both tags parse as semver).
pub fn is_newer_tag(installed: &str, candidate: &str) -> bool {
    let (inst, cand) = (installed.trim(), candidate.trim());
    if cand.is_empty() {
        return false;
    }
    if inst.is_empty() {
        return true;
    }
    if let (Some((mut a_nums, a_pre)), Some((mut b_nums, b_pre))) = (parse_semver(inst), parse_semver(cand)) {
        let len = a_nums.len().max(b_nums.len());
        a_nums.resize(len, 0);
        b_nums.resize(len, 0);
        return match b_nums.cmp(&a_nums) {
            std::cmp::Ordering::Greater => true,
            std::cmp::Ordering::Less => false,
            std::cmp::Ordering::Equal => match (a_pre, b_pre) {
                (Some(_), None) => true,
                (None, Some(_)) => false,
                (None, None) => false,
                (Some(ap), Some(bp)) => bp > ap,
            },
        };
    }
    !cand.eq_ignore_ascii_case(inst)
}

fn valid_segment(s: &str) -> bool {
    !s.is_empty() && s != "." && !s.contains("..") && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host.contains('.')
        && !host.eq_ignore_ascii_case("localhost")
        && !host.contains("..")
        && host.chars().all(|c| c.is_ascii_alphanumeric() || ".-".contains(c))
        && !host.bytes().all(|b| b.is_ascii_digit() || b == b'.')
}

/// Normalizes a user-pasted repository link:
/// - `owner/repo` or `https://github.com/owner/repo[/...]` -> `owner/repo`
/// - `https://<host>/<owner>/<repo>[/...]` or `<host>/<owner>/<repo>` (Forgejo/Gitea, e.g.
///   `https://git.gtahub.st/seven/homestead`) -> `https://<host>/<owner>/<repo>`
pub fn parse_repo_input(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() || s.to_ascii_lowercase().starts_with("http://") || s.contains('@') {
        return None;
    }
    let without_scheme = s.strip_prefix("https://").or_else(|| s.strip_prefix("HTTPS://")).unwrap_or(s);
    if without_scheme.contains("://") || without_scheme.contains(':') {
        return None;
    }
    let cleaned = without_scheme.split(['?', '#']).next().unwrap_or(without_scheme).trim_end_matches('/');
    let parts: Vec<&str> = cleaned.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() == 2 && !parts[0].contains('.') {
        let (owner, repo) = (parts[0], parts[1].strip_suffix(".git").unwrap_or(parts[1]));
        return (valid_segment(owner) && valid_segment(repo)).then(|| format!("{owner}/{repo}"));
    }
    if parts.len() >= 3 {
        let host = parts[0].to_ascii_lowercase();
        let owner = parts[1];
        let repo = parts[2].strip_suffix(".git").unwrap_or(parts[2]);
        if !valid_host(&host) || !valid_segment(owner) || !valid_segment(repo) {
            return None;
        }
        return if host == "github.com" {
            Some(format!("{owner}/{repo}"))
        } else {
            Some(format!("https://{host}/{owner}/{repo}"))
        };
    }
    None
}

/// Splits a normalized `repo` string into `(host, "owner/repo")`.
fn split_forge(repo: &str) -> Option<(String, String)> {
    let norm = parse_repo_input(repo)?;
    if let Some(rest) = norm.strip_prefix("https://") {
        let (host, slug) = rest.split_once('/')?;
        Some((host.to_ascii_lowercase(), slug.to_owned()))
    } else {
        Some(("github.com".to_owned(), norm))
    }
}

/// Returns the browsable HTTPS repository page URL for both GitHub and Forgejo/Gitea repos.
pub fn repo_page_url(repo: &str) -> Option<String> {
    let norm = parse_repo_input(repo)?;
    if norm.starts_with("https://") {
        Some(norm)
    } else {
        Some(format!("https://github.com/{norm}"))
    }
}

/// Preview of a mod fetched by repository URL (GitHub or Forgejo/Gitea) before downloading.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UrlPreview {
    pub id: String,
    pub name: String,
    pub repo: String,
    pub tag: String,
    pub asset_name: String,
    pub asset_size: u64,
    pub catalog_match: bool,
}

/// Filename of the privacy-safe mod installation diagnostic log under `<home>\logs\`.
pub const INSTALL_LOG: &str = "mod-install.log";

/// Path to `<home>\logs\mod-install.log`.
pub fn install_log_path(home: &Path) -> PathBuf {
    home.join("logs").join(INSTALL_LOG)
}

#[derive(Clone, Debug, Default)]
struct DiagReport {
    action: &'static str,
    source: String,
    release_tag: Option<String>,
    available_assets: Vec<String>,
    selected_asset: Option<String>,
    archive_entries: Vec<String>,
    archive_total: usize,
}

impl DiagReport {
    fn new(action: &'static str, source: String) -> Self {
        Self { action, source, ..Self::default() }
    }

    fn set_release(&mut self, release: &Release) {
        self.release_tag = Some(release.tag.clone());
        self.available_assets = release
            .assets
            .iter()
            .map(|a| format!("{} ({} bytes, sha256={})", a.name, a.size, if a.sha256.is_some() { "yes" } else { "no" }))
            .collect();
    }

    fn set_members(&mut self, members: &[Member]) {
        self.archive_total = members.len();
        self.archive_entries = members.iter().take(40).map(|m| format!("{} ({} bytes)", m.name, m.size)).collect();
    }
}

fn write_diag_log(home: &Path, report: &DiagReport, reason: &str) {
    use std::io::Write;
    let logs = home.join("logs");
    let _ = std::fs::create_dir_all(&logs);
    let path = logs.join(INSTALL_LOG);
    let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) else {
        return;
    };
    let mut text = format!(
        "=== {} | mod-install failure ===\r\nlauncher: Clancy N. v{} (base Clancy v{})\r\naction: {}\r\nsource: {}\r\n",
        crate::paths::stamp_now(),
        env!("CARGO_PKG_VERSION"),
        crate::paths::BASE_VERSION,
        report.action,
        report.source,
    );
    if let Some(tag) = &report.release_tag {
        text.push_str(&format!("release_tag: {tag}\r\n"));
    }
    if !report.available_assets.is_empty() {
        text.push_str("available_assets:\r\n");
        for a in &report.available_assets {
            text.push_str(&format!("  - {a}\r\n"));
        }
    }
    if let Some(sel) = &report.selected_asset {
        text.push_str(&format!("selected_asset: {sel}\r\n"));
    }
    if report.archive_total > 0 {
        text.push_str(&format!("archive_entries (showing {} of {}):\r\n", report.archive_entries.len(), report.archive_total));
        for e in &report.archive_entries {
            text.push_str(&format!("  - {e}\r\n"));
        }
    }
    text.push_str(&format!("reason: {reason}\r\n\r\n"));
    let _ = f.write_all(text.as_bytes());
}

/// Inspects the latest release of a user-provided GitHub or Forgejo/Gitea repository link
/// (verifying that an installable asset and a published SHA-256 exist) without downloading it.
pub fn inspect_repo_url(repo_raw: &str, catalog: &[Entry]) -> Result<UrlPreview> {
    inspect_repo_url_inner(None, repo_raw, catalog)
}

/// Like [`inspect_repo_url`], appending a diagnostic report to `<home>\logs\mod-install.log` on failure.
pub fn inspect_repo_url_logged(home: &Path, repo_raw: &str, catalog: &[Entry]) -> Result<UrlPreview> {
    inspect_repo_url_inner(Some(home), repo_raw, catalog)
}

fn inspect_repo_url_inner(log_home: Option<&Path>, repo_raw: &str, catalog: &[Entry]) -> Result<UrlPreview> {
    let mut report = DiagReport::new("url-inspect", repo_raw.trim().to_owned());
    let res = (|| -> Result<UrlPreview> {
        let repo = parse_repo_input(repo_raw).context("invalid repository link")?;
        report.source = repo.clone();
        let (id, name, repo, catalog_match) = match catalog.iter().find(|e| {
            !e.incompatible
                && !e.redundant
                && (e.repo.eq_ignore_ascii_case(&repo)
                    || repo_page_url(&e.repo).as_deref().is_some_and(|u| u.eq_ignore_ascii_case(&repo)))
        }) {
            Some(e) => (e.id.clone(), e.name.clone(), e.repo.clone(), true),
            None => {
                let (_, slug) = split_forge(&repo).context("invalid repository link")?;
                let repo_name = slug.rsplit('/').next().unwrap_or(&slug);
                (slug_id(repo_name), display_title(repo_name), repo, false)
            }
        };
        let release_json = clancy_net::text(&release_url(&repo, None)).context("could not fetch latest release")?;
        let release = read_release(&release_json, &repo).context("the release answer could not be read")?;
        report.set_release(&release);
        let asset = pick_asset(&release, None).context("the release has no file the launcher installs (a .zip, or a .asi or .dll)")?;
        report.selected_asset = Some(asset.name.clone());
        if asset.size > ASSET_MOST {
            bail!("{} is {} MB, more than the launcher takes", asset.name, asset.size >> 20);
        }
        if !safe_rel(&asset.name) || asset.name.contains('/') {
            bail!("a file name the launcher does not take: {}", asset.name);
        }
        if asset.sha256.is_none() {
            let sums = sums_asset(&release).context("the release publishes no SHA-256 of its file: not installed")?;
            let sums_text = clancy_net::text(&sums.url)?;
            sum_of(&sums_text, &asset.name).context("the release's checksums do not name its file: not installed")?;
        }
        Ok(UrlPreview {
            id,
            name,
            repo,
            tag: release.tag.clone(),
            asset_name: asset.name.clone(),
            asset_size: asset.size,
            catalog_match,
        })
    })();
    if let (Err(e), Some(home)) = (&res, log_home) {
        write_diag_log(home, &report, &format!("{e:#}"));
    }
    res
}

/// Checks `<repo>/releases/latest` via HTTP redirect first (no API rate-limit cost), falling back
/// to the GitHub or Forgejo/Gitea JSON API if needed.
pub fn latest_release_tag(repo: &str) -> Option<String> {
    let page = repo_page_url(repo)?;
    if let Ok(loc) = clancy_net::location(&format!("{page}/releases/latest"))
        && let Some((_, after)) = loc.split_once("/releases/tag/")
    {
        let tag = after.split(['?', '#', '/']).next().unwrap_or(after).trim();
        if !tag.is_empty() {
            return Some(tag.to_owned());
        }
    }
    let text = clancy_net::text(&release_url(repo, None)).ok()?;
    read_release(&text, repo).map(|r| r.tag).filter(|t| !t.is_empty())
}

/// The address of the release API (GitHub or Forgejo/Gitea) for `repo`: latest or a pinned tag.
pub fn release_url(repo: &str, tag: Option<&str>) -> String {
    match split_forge(repo) {
        Some((host, slug)) if host != "github.com" => match tag {
            Some(t) => format!("https://{host}/api/v1/repos/{slug}/releases/tags/{t}"),
            None => format!("https://{host}/api/v1/repos/{slug}/releases/latest"),
        },
        _ => match tag {
            Some(t) => format!("https://api.github.com/repos/{repo}/releases/tags/{t}"),
            None => format!("https://api.github.com/repos/{repo}/releases/latest"),
        },
    }
}

/// [`Release`] from GitHub's or Forgejo/Gitea's JSON; only the files of `repo`'s own releases
/// (an address elsewhere is left out).
pub fn read_release(text: &str, repo: &str) -> Option<Release> {
    let v = json::parse(text)?;
    let tag = v.get("tag_name").text()?.to_owned();
    let own = format!("{}/releases/download/", repo_page_url(repo)?).to_ascii_lowercase();
    let assets = v
        .get("assets")
        .list()
        .iter()
        .filter_map(|a| {
            let url = a.get("browser_download_url").text()?.to_owned();
            if !url.to_ascii_lowercase().starts_with(&own) {
                return None;
            }
            let sha256 = a.get("digest").text().and_then(|d| d.strip_prefix("sha256:")).filter(|h| is_sha(h)).map(str::to_ascii_uppercase);
            Some(Asset { name: a.get("name").text()?.to_owned(), url, size: a.get("size").number().unwrap_or(0.0) as u64, sha256 })
        })
        .collect();
    Some(Release { tag, assets })
}

fn is_sha(h: &str) -> bool {
    h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit())
}

fn lower_ext(name: &str) -> String {
    Path::new(name).extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

/// Ranks a release asset name for Windows/Clancy compatibility (lower tuple wins).
fn asset_rank(name: &str) -> (u8, usize) {
    let lower = name.to_ascii_lowercase();
    let tokens: Vec<&str> = lower.split(|c: char| !c.is_ascii_alphanumeric()).filter(|t| !t.is_empty()).collect();
    const WRONG_OS: &[&str] = &["linux", "pengvin", "steamos", "macos", "darwin", "osx", "ubuntu", "debian", "fedora", "arch", "arm64", "aarch64", "x86", "win32"];
    const AUX: &[&str] = &["src", "source", "sources", "pdb", "pdbs", "symbols", "debug", "sdk", "docs"];
    const WIN: &[&str] = &["windows", "win", "win64", "x64", "amd64"];
    let tier = if tokens.iter().any(|t| WRONG_OS.contains(t)) {
        4
    } else if tokens.iter().any(|t| AUX.contains(t)) {
        3
    } else if tokens.contains(&"clancy") {
        0
    } else if tokens.iter().any(|t| WIN.contains(t)) {
        1
    } else {
        2
    };
    (tier, name.len())
}

/// The file of a release to install: for a verified mod, the one of its SHA-256; else its best
/// `.zip` (preferring Windows/Clancy archives over Linux/macOS/source ones, then shortest name),
/// or a `.asi`/`.dll`, then a `.luau` script.
pub fn pick_asset<'a>(release: &'a Release, curated: Option<&Curated>) -> Option<&'a Asset> {
    if let Some(c) = curated {
        return release.assets.iter().find(|a| a.sha256.as_deref() == Some(c.sha256.as_str()));
    }
    let allowed = |a: &&Asset| {
        let low = a.name.to_ascii_lowercase();
        !NEVER_NAMES.contains(&low.as_str()) && !low.starts_with("xinput")
    };
    let best_zip = release.assets.iter().filter(|a| lower_ext(&a.name) == "zip").filter(allowed).min_by_key(|a| asset_rank(&a.name));
    best_zip
        .or_else(|| release.assets.iter().filter(|a| matches!(lower_ext(&a.name).as_str(), "asi" | "dll")).filter(allowed).min_by_key(|a| asset_rank(&a.name)))
        .or_else(|| release.assets.iter().filter(|a| lower_ext(&a.name) == "luau").filter(allowed).min_by_key(|a| asset_rank(&a.name)))
}

/// A release's checksum file (`SHA256SUMS*`, `*.sha256`), for a file the release gives no digest of.
pub fn sums_asset(release: &Release) -> Option<&Asset> {
    release.assets.iter().find(|a| {
        let n = a.name.to_ascii_lowercase();
        n.contains("sha256sums") || n.ends_with(".sha256") || n == "checksums.txt"
    })
}

/// The SHA-256 a checksum file gives for `name` (`<hex>  <name>`, `<hex> *<name>`, or a file of one hash).
pub fn sum_of(sums: &str, name: &str) -> Option<String> {
    let mut lines = sums.lines().map(str::trim).filter(|l| !l.is_empty());
    let found = sums.lines().map(str::trim).find_map(|l| {
        let (hash, file) = l.split_once(char::is_whitespace)?;
        (file.trim().trim_start_matches('*') == name && is_sha(hash)).then(|| hash.to_ascii_uppercase())
    });
    found.or_else(|| {
        let first = lines.next()?;
        (lines.next().is_none() && is_sha(first)).then(|| first.to_ascii_uppercase())
    })
}

/// A file of a zip: its name as kept and its size unpacked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub name: String,
    pub size: u64,
}

/// The files of the zip `bytes` (its central directory read; nothing unpacked): `None` for what is
/// not a zip, or one the launcher does not take (encrypted, ZIP64).
pub fn zip_members(bytes: &[u8]) -> Option<Vec<Member>> {
    zip_members_at_most(bytes, FILES_MOST)
}

/// [`zip_members`] of an archive of at most `most` files (a mod's: [`FILES_MOST`]).
pub fn zip_members_at_most(bytes: &[u8], most: usize) -> Option<Vec<Member>> {
    let u16_at = |at: usize| bytes.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let u32_at = |at: usize| bytes.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let from = bytes.len().saturating_sub(22 + 0xFFFF);
    let end = (from..bytes.len().saturating_sub(21)).rev().find(|&i| u32_at(i) == Some(0x0605_4b50))?;
    let count = u16_at(end + 10)? as usize;
    let mut at = u32_at(end + 16)? as usize;
    if at == 0xFFFF_FFFF || count == 0xFFFF {
        return None;
    }
    let mut out = Vec::with_capacity(count.min(most + 1));
    for _ in 0..count {
        if u32_at(at)? != 0x0201_4b50 {
            return None;
        }
        let made_by = u16_at(at + 4)?;
        let flags = u16_at(at + 8)?;
        let attributes = u32_at(at + 38)?;
        // A link (a Unix one's mode in the attributes' high half): never taken, the whole zip refused.
        if made_by >> 8 == 3 && (attributes >> 16) & 0o170_000 == 0o120_000 {
            return None;
        }
        let size = u32_at(at + 24)?;
        let (name_len, extra, comment) = (u16_at(at + 28)? as usize, u16_at(at + 30)? as usize, u16_at(at + 32)? as usize);
        if flags & 1 != 0 || size == 0xFFFF_FFFF {
            return None;
        }
        let name = String::from_utf8_lossy(bytes.get(at + 46..at + 46 + name_len)?).into_owned();
        out.push(Member { name, size: u64::from(size) });
        at += 46 + name_len + extra + comment;
        if out.len() > most {
            return None;
        }
    }
    Some(out)
}

/// Where each file of a package goes: `(its name in the package, its path under mods\)`.
pub type Plan = Vec<(String, String)>;

/// A verified mod's plan: exactly its files, from its folder in the package; one missing there is
/// refused.
pub fn plan_curated(members: &[Member], c: &Curated) -> Result<Plan, String> {
    c.files
        .iter()
        .map(|(rel, _)| {
            let name = c.members.iter().find(|(r, _)| r == rel).map_or_else(|| format!("{}{rel}", c.root), |(_, m)| m.clone());
            if !rel.split('/').all(windows_part) {
                return Err(format!("the list names a file Windows reads as another: {rel}"));
            }
            members.iter().find(|m| m.name.replace('\\', "/") == name).map(|m| (m.name.clone(), rel.clone())).ok_or_else(|| format!("{name} is not in the package"))
        })
        .collect()
}

/// A folder's or file's name that Windows writes as itself: not empty, not ending in `.` or a
/// space (Windows drops those: `vise.` is `vise`), no stream (`:`) nor character Windows refuses,
/// and not a device's name (`CON`, `NUL`, `COM1`, ... with any extension).
fn windows_part(part: &str) -> bool {
    const DEVICES: [&str; 4] = ["con", "prn", "aux", "nul"];
    let stem = part.split('.').next().unwrap_or(part).trim_end().to_ascii_lowercase();
    let numbered = |p: &str| {
        stem.strip_prefix(p).is_some_and(|n| n.chars().count() == 1 && n.chars().all(|c| c.is_ascii_digit() || matches!(c, '\u{b9}' | '\u{b2}' | '\u{b3}')))
    };
    !part.is_empty()
        && !part.ends_with(['.', ' '])
        && !part.chars().any(|c| c.is_control() || matches!(c, ':' | '<' | '>' | '"' | '|' | '?' | '*'))
        && !DEVICES.contains(&stem.as_str())
        && !numbered("com")
        && !numbered("lpt")
}

/// A name never copied ([`NEVER_NAMES`], `xinput*.dll`) or of a kind that runs ([`NEVER_KINDS`]).
fn never_copied(path: &str) -> bool {
    let file = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    NEVER_NAMES.contains(&file.as_str()) || (file.starts_with("xinput") && file.ends_with(".dll")) || NEVER_KINDS.contains(&lower_ext(&file).as_str())
}

/// The package's files that go into `mods\`, from its index: its root is the shallowest folder
/// with a `.asi` in it (else a `.dll` that may be copied); there only `.asi` and `.dll` files are
/// taken, and its folders whole but for what [`never_copied`] leaves out; nothing outside the root.
/// A name that climbs out (`..`), is absolute or has a drive is refused, as are too many files or
/// bytes.
pub fn plan(members: &[Member]) -> Result<Plan, String> {
    let mut files = Vec::new();
    for m in members {
        let name = m.name.replace('\\', "/");
        if name.ends_with('/') {
            continue;
        }
        if name.starts_with('/') || name.contains(':') || name.split('/').any(|p| p == ".." || p == ".") {
            return Err(format!("the package has a file outside its folder: {name}"));
        }
        // A name Windows writes as another (`vise.` is `vise`), a device (`NUL`) or a stream.
        if !name.split('/').all(windows_part) {
            return Err(format!("the package has a file whose name Windows reads as another: {name}"));
        }
        // A name tar would read as an option or a pattern.
        if name.split('/').any(|p| p.starts_with(['-', '@'])) || name.contains(['*', '?', '[', ']']) {
            return Err(format!("the package has a file whose name the launcher does not take: {name}"));
        }
        files.push((m.name.clone(), name, m.size));
    }
    let depth = |n: &str| n.matches('/').count();
    let folder = |n: &str| n.rsplit_once('/').map_or(String::new(), |(d, _)| format!("{d}/"));
    let root = ["asi", "dll"]
        .iter()
        .find_map(|ext| files.iter().filter(|(_, n, _)| lower_ext(n) == *ext && !never_copied(n)).map(|(_, n, _)| n.as_str()).min_by_key(|n| depth(n)).map(folder))
        .ok_or_else(|| {
            if files.iter().any(|(_, n, _)| matches!(lower_ext(n).as_str(), "so" | "dylib")) {
                "the package only contains Linux/macOS binaries (.so/.dylib), not a Windows .dll, .asi, or .luau"
            } else {
                "the package has no .asi nor .dll to install"
            }
        })?;
    let mut out = Vec::new();
    let mut bytes = 0u64;
    for (kept, name, size) in &files {
        let Some(rel) = name.strip_prefix(&root) else { continue };
        // VISE's folder is the curated list's alone: a mod not of it never writes there.
        if rel.split('/').next().is_some_and(|first| first.eq_ignore_ascii_case(UNSUPPORTED_LOADER)) && rel.contains('/') {
            return Err(format!("the package has files for VISE's folder, which only the checked list installs: {name}"));
        }
        let top = !rel.contains('/');
        if never_copied(rel) || (top && !matches!(lower_ext(rel).as_str(), "asi" | "dll")) {
            continue;
        }
        bytes += size;
        out.push((kept.clone(), rel.to_owned()));
    }
    if out.len() > FILES_MOST || bytes > BYTES_MOST {
        return Err(format!("the package is too large ({} files, {} MB)", out.len(), bytes >> 20));
    }
    Ok(out)
}

/// Like [`plan`], for a user-selected local package or custom URL release:
/// - For native `.asi`/`.dll` mods: keeps `.asi`, `.dll`, top-level config files (`.ini`, `.toml`,
///   `.json`, `.cfg`), and companion subfolders.
/// - For VISE `.luau` script mods (when no `.asi`/`.dll` exists): maps the script, configs, and
///   companion folders under `vise/scripts/`.
pub fn plan_local(members: &[Member]) -> Result<Plan, String> {
    let mut files = Vec::new();
    for m in members {
        let name = m.name.replace('\\', "/");
        if name.ends_with('/') {
            continue;
        }
        if name.starts_with('/') || name.contains(':') || name.split('/').any(|p| p == ".." || p == ".") {
            return Err(format!("the package has a file outside its folder: {name}"));
        }
        if !name.split('/').all(windows_part) {
            return Err(format!("the package has a file whose name Windows reads as another: {name}"));
        }
        if name.split('/').any(|p| p.starts_with(['-', '@'])) || name.contains(['*', '?', '[', ']']) {
            return Err(format!("the package has a file whose name the launcher does not take: {name}"));
        }
        files.push((m.name.clone(), name, m.size));
    }
    let depth = |n: &str| n.matches('/').count();
    let folder = |n: &str| n.rsplit_once('/').map_or(String::new(), |(d, _)| format!("{d}/"));
    let native_root = ["asi", "dll"]
        .iter()
        .find_map(|ext| files.iter().filter(|(_, n, _)| lower_ext(n) == *ext && !never_copied(n)).map(|(_, n, _)| n.as_str()).min_by_key(|n| depth(n)).map(folder));
    let (root, is_luau) = match native_root {
        Some(r) => (r, false),
        None => {
            let luau_root = files
                .iter()
                .filter(|(_, n, _)| lower_ext(n) == "luau" && !never_copied(n))
                .map(|(_, n, _)| n.as_str())
                .min_by_key(|n| depth(n))
                .map(folder)
                .ok_or_else(|| {
                    if files.iter().any(|(_, n, _)| matches!(lower_ext(n).as_str(), "so" | "dylib")) {
                        "the package only contains Linux/macOS binaries (.so/.dylib), not a Windows .dll, .asi, or .luau"
                    } else {
                        "the package has no .asi, .dll, nor .luau to install"
                    }
                })?;
            (luau_root, true)
        }
    };
    let mut out = Vec::new();
    let mut bytes = 0u64;
    for (kept, name, size) in &files {
        let Some(rel) = name.strip_prefix(&root) else { continue };
        if !is_luau && rel.split('/').next().is_some_and(|first| first.eq_ignore_ascii_case(UNSUPPORTED_LOADER)) && rel.contains('/') {
            return Err(format!("the package has files for VISE's folder, which only the checked list installs: {name}"));
        }
        let top = !rel.contains('/');
        let keep_top = if is_luau {
            matches!(lower_ext(rel).as_str(), "luau" | "ini" | "toml" | "json" | "cfg")
        } else {
            matches!(lower_ext(rel).as_str(), "asi" | "dll" | "ini" | "toml" | "json" | "cfg")
        };
        if never_copied(rel) || (top && !keep_top) {
            continue;
        }
        let dest = if is_luau { format!("vise/scripts/{rel}") } else { rel.to_owned() };
        bytes += size;
        out.push((kept.clone(), dest));
    }
    if out.len() > FILES_MOST || bytes > BYTES_MOST {
        return Err(format!("the package is too large ({} files, {} MB)", out.len(), bytes >> 20));
    }
    Ok(out)
}

/// Chooses the destination prefix under `mods\` for a mod:
/// - VISE and VISE scripts (`vise/...`) stay under `mods\vise\`.
/// - Existing managed mods keep their current prefix (`packages/<pkg>/` or flat `""`).
/// - Untracked DLLs/ASIs already sitting loosely in `mods\` are adopted in place (`""`).
/// - Every new DLL/ASI mod is isolated in `mods\packages\<id>\` (version-independent folder name).
fn target_prefix(home: &Path, mods: &Path, id: &str, plan: &Plan) -> String {
    if plan.iter().any(|(_, rel)| rel.to_ascii_lowercase().starts_with("vise/")) {
        return String::new();
    }
    if let Some(prev) = installed(home).into_iter().find(|r| r.id == id) {
        let pkg_prefix = prev.files.iter().find_map(|(f, _)| {
            let rest = f.strip_prefix("packages/")?;
            let (pkg, _) = rest.split_once('/')?;
            Some(format!("packages/{pkg}/"))
        });
        return pkg_prefix.unwrap_or_default();
    }
    let loose_exists = plan.iter().any(|(_, rel)| {
        !rel.contains('/')
            && matches!(lower_ext(rel).as_str(), "asi" | "dll")
            && (mods.join(rel).is_file() || mods.join(format!("{rel}{}", crate::mods::OFF)).is_file())
    });
    if loose_exists {
        return String::new();
    }
    format!("{}/{id}/", crate::mods::PACKAGES_DIR)
}

fn apply_prefix(plan: &mut Plan, prefix: &str) {
    if prefix.is_empty() {
        return;
    }
    for (_, rel) in plan.iter_mut() {
        if !rel.starts_with(prefix) {
            *rel = format!("{prefix}{rel}");
        }
    }
}

/// Preview of a local `.zip`, `.dll`, `.asi`, or `.luau` mod before copying any file into `mods\`.
#[derive(Clone, Debug)]
pub struct LocalPreview {
    pub source: PathBuf,
    pub id: String,
    pub name: String,
    pub version: String,
    pub entries: Vec<String>,
    pub folders: Vec<String>,
    pub file_count: usize,
    pub total_bytes: u64,
    pub skipped_count: usize,
    pub updating_existing: bool,
    pub existing_untracked: Vec<String>,
    pub needs_vise: bool,
}

/// Normalizes a mod name or filename stem into a safe record id (`a-z`, `0-9`, `-`).
pub fn slug_id(raw: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() { "local-mod".to_owned() } else { trimmed.to_owned() }
}

fn display_title(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "Local mod".to_owned();
    }
    if trimmed.chars().any(char::is_uppercase) {
        return trimmed.to_owned();
    }
    let mut chars = trimmed.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => trimmed.to_owned(),
    }
}

fn inspect_local_inner(home: &Path, mods: &Path, source: &Path, target_id: Option<&str>, report: &mut DiagReport) -> Result<(LocalPreview, Plan, Vec<(String, u64)>)> {
    if !source.is_file() {
        bail!("file not found: {}", file_name(source));
    }
    let src_name = file_name(source);
    report.source = src_name.clone();
    let ext = lower_ext(&src_name);
    let meta = std::fs::metadata(source).with_context(|| format!("reading {src_name}"))?;
    if meta.len() > LOCAL_ARCHIVE_MOST {
        bail!("{} is {} MB, more than the launcher takes", src_name, meta.len() >> 20);
    }
    let mut declared: Vec<(String, u64)> = Vec::new();
    let (mut plan, skipped_count, mut version) = if ext == "zip" {
        let bytes = std::fs::read(source).with_context(|| format!("reading {src_name}"))?;
        let members = zip_members_at_most(&bytes, FILES_MOST).context("the package is not a zip the launcher reads (or has a link or too many files)")?;
        report.set_members(&members);
        declared = members.iter().map(|m| (m.name.clone(), m.size)).collect();
        let file_members = members.iter().filter(|m| !m.name.ends_with('/') && !m.name.ends_with('\\')).count();
        let plan = plan_local(&members).map_err(anyhow::Error::msg)?;
        let skipped = file_members.saturating_sub(plan.len());
        let ver = crate::mods::extract_version_token(&src_name).unwrap_or_default();
        (plan, skipped, ver)
    } else if matches!(ext.as_str(), "dll" | "asi" | "luau") {
        if never_copied(&src_name) {
            bail!("{src_name} is not a file the launcher copies");
        }
        if ext == "dll" && system_library(&src_name) {
            bail!("{src_name} has the name of one of Windows' libraries: not installed");
        }
        if !safe_rel(&src_name) || src_name.contains('/') {
            bail!("a file name the launcher does not take: {src_name}");
        }
        declared.push((src_name.clone(), meta.len()));
        let ver = if ext == "luau" {
            crate::mods::extract_version_token(&src_name).unwrap_or_default()
        } else {
            crate::mods::file_version(source).or_else(|| crate::mods::extract_version_token(&src_name)).unwrap_or_default()
        };
        let dest = if ext == "luau" { format!("vise/scripts/{src_name}") } else { src_name.clone() };
        (vec![(src_name.clone(), dest)], 0, ver)
    } else {
        bail!("unsupported file type: {src_name} (choose a .zip, .dll, .asi, or .luau)");
    };

    let needs_vise = plan.iter().any(|(_, rel)| rel.to_ascii_lowercase().starts_with("vise/scripts/"));
    let entries: Vec<String> = plan
        .iter()
        .filter(|(_, rel)| {
            (!rel.contains('/') && matches!(lower_ext(rel).as_str(), "asi" | "dll"))
                || (rel.to_ascii_lowercase().starts_with("vise/scripts/")
                    && rel.matches('/').count() == 2
                    && lower_ext(rel) == "luau")
        })
        .map(|(_, rel)| rel.clone())
        .collect();
    if entries.is_empty() {
        bail!("the package has no .asi, .dll, nor .luau to install");
    }

    let mut folders: Vec<String> = plan
        .iter()
        .filter_map(|(_, rel)| {
            if needs_vise {
                rel.strip_prefix("vise/scripts/")?.split_once('/').map(|(d, _)| d.to_owned())
            } else {
                rel.split_once('/').map(|(d, _)| d.to_owned())
            }
        })
        .collect();
    folders.sort_by_key(|a| a.to_ascii_lowercase());
    folders.dedup_by(|a, b| a.eq_ignore_ascii_case(b));

    let primary_stem = Path::new(&entries[0])
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "local-mod".to_owned());
    let matched_folder = folders.iter().find(|f| f.eq_ignore_ascii_case(&primary_stem));
    let name = matched_folder.cloned().unwrap_or_else(|| display_title(&primary_stem));
    let id = match target_id.filter(|t| !t.is_empty()) {
        Some(t) => t.to_owned(),
        None => slug_id(&primary_stem),
    };
    let record = record_path(home, &id).context("a mod id the launcher does not take")?;
    let prefix = target_prefix(home, mods, &id, &plan);
    apply_prefix(&mut plan, &prefix);
    let records = installed(home);
    let updating_existing = record.is_file();
    let ours = |rel: &str| records.iter().any(|r| r.id == id && r.files.iter().any(|(f, _)| f.eq_ignore_ascii_case(rel)));
    let mut existing_untracked = Vec::new();
    for (_, rel) in &plan {
        if let Some(other) = records.iter().find(|r| r.id != id && r.files.iter().any(|(f, _)| f.eq_ignore_ascii_case(rel))) {
            bail!("{rel} is {}'s: not installed", other.id);
        }
        let to = mods.join(rel.replace('/', "\\"));
        if (to.exists() || to.with_file_name(format!("{}{}", file_name(&to), crate::mods::OFF)).exists()) && !ours(rel) {
            existing_untracked.push(rel.clone());
        }
    }
    if version.is_empty() && updating_existing {
        // Keep previously recorded version if caller didn't supply a new one yet.
        if let Some(prev) = records.iter().find(|r| r.id == id) {
            version = prev.tag.clone();
        }
    }
    let total_bytes: u64 = plan
        .iter()
        .filter_map(|(kept, _)| declared.iter().find(|(n, _)| n == kept).map(|(_, s)| *s))
        .sum();
    let preview = LocalPreview {
        source: source.to_path_buf(),
        id,
        name,
        version,
        entries,
        folders,
        file_count: plan.len(),
        total_bytes,
        skipped_count,
        updating_existing,
        existing_untracked,
        needs_vise,
    };
    Ok((preview, plan, declared))
}

/// Inspects a local `.zip`, `.dll`, or `.asi` without extracting or modifying `mods\`.
pub fn inspect_local(home: &Path, mods: &Path, source: &Path, target_id: Option<&str>) -> Result<LocalPreview> {
    let mut report = DiagReport::new("local-inspect", file_name(source));
    let res = inspect_local_inner(home, mods, source, target_id, &mut report).map(|(p, _, _)| p);
    if let Err(e) = &res {
        write_diag_log(home, &report, &format!("{e:#}"));
    }
    res
}

/// Installs or updates a local `.zip`, `.dll`, or `.asi` mod into `mods\` and records it under
/// `<home>\mods-installed\<id>.txt`.
pub fn install_local(home: &Path, mods: &Path, source: &Path, target_id: Option<&str>, progress: &Progress) -> Result<Installed> {
    let mut report = DiagReport::new("local-install", file_name(source));
    let res = install_local_inner(home, mods, source, target_id, progress, &mut report);
    if let Err(e) = &res {
        write_diag_log(home, &report, &format!("{e:#}"));
    }
    res
}

fn install_local_inner(home: &Path, mods: &Path, source: &Path, target_id: Option<&str>, progress: &Progress, report: &mut DiagReport) -> Result<Installed> {
    let (mut preview, plan, declared) = inspect_local_inner(home, mods, source, target_id, report)?;
    let record = record_path(home, &preview.id).context("a mod id the launcher does not take")?;
    let src_name = file_name(source);
    let ext = lower_ext(&src_name);
    say(progress, format!("{src_name}: SHA-256"));
    let sha256 = clancy_net::sha256_file(source)?;
    let work = std::env::temp_dir().join(format!("clancy-mod-local-{}-{}", preview.id, std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work)?;
    let from = if ext == "zip" {
        say(progress, format!("{}: {}", preview.name, preview.file_count));
        let out = work.join("x");
        let names: Vec<String> = plan.iter().map(|(k, _)| k.clone()).collect();
        clancy_net::unzip(source, &out, &names)?;
        out
    } else {
        let dir = source.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
        dir
    };
    let entry = Entry { id: preview.id.clone(), name: preview.name.clone(), ..Entry::default() };
    let prefix = target_prefix(home, mods, &preview.id, &plan);
    let mut ready = Prepared {
        entry,
        curated: None,
        tag: preview.version.clone(),
        asset: src_name,
        sha256,
        plan,
        from,
        work,
        allow_untracked: true,
        prefix,
    };
    let mut bytes = 0u64;
    for (kept, rel) in &ready.plan {
        let got = ready.from.join(kept.replace('/', "\\"));
        if !got.is_file() {
            bail!("{kept} was not unpacked");
        }
        if ext == "zip" && !plain_path(&ready.from, kept) {
            bail!("{kept} is a link: not installed");
        }
        let len = std::fs::metadata(&got)?.len();
        if ext == "zip" && declared.iter().find(|(n, _)| n == kept).is_some_and(|(_, size)| len > *size) {
            bail!("{kept} is larger than its package says: not installed");
        }
        bytes += len;
        if bytes > BYTES_MOST {
            bail!("the package unpacks to more than {} MB: not installed", BYTES_MOST >> 20);
        }
        if !rel.contains('/') && lower_ext(rel) == "dll" && system_library(rel) {
            bail!("{rel} has the name of one of Windows' libraries: not installed");
        }
    }
    // Refine version from unpacked PE / companion manifest if filename didn't supply one.
    if preview.version.is_empty() {
        let detected = ready
            .plan
            .iter()
            .filter(|(_, rel)| !rel.contains('/') && matches!(lower_ext(rel).as_str(), "asi" | "dll"))
            .find_map(|(kept, _)| crate::mods::file_version(&ready.from.join(kept.replace('/', "\\"))))
            .or_else(|| {
                preview.folders.iter().find_map(|f| {
                    let first_kept = ready.plan.iter().find(|(_, rel)| rel.starts_with(&format!("{f}/")))?.0.clone();
                    let folder_rel = first_kept.rsplit_once('/')?.0;
                    crate::mods::companion_version_in(&ready.from.join(folder_rel.replace('/', "\\")))
                })
            });
        if let Some(v) = detected {
            preview.version = v;
        }
    }
    ready.tag = preview.version.clone();
    // Conflict check only against OTHER managed mod records (untracked files are permitted once confirmed).
    let records = installed(home);
    for (_, rel) in &ready.plan {
        if let Some(other) = records.iter().find(|r| r.id != ready.entry.id && r.files.iter().any(|(f, _)| f.eq_ignore_ascii_case(rel))) {
            bail!("{rel} is {}'s: not installed", other.id);
        }
    }
    let before = std::fs::read_to_string(&record).ok().and_then(|t| Record::parse(&t));
    if let Some(b) = &before {
        backup_inis(home, mods, b);
    }
    // Also back up any planned `.ini` already present in `mods\` (even if previously untracked).
    backup_existing_inis(home, mods, &ready.entry.id, &ready.plan);
    let mut made: Vec<PathBuf> = Vec::new();
    let copied = copy_plan(mods, &ready, before.as_ref(), &mut made);
    let (files, restored) = match copied {
        Ok(done) => done,
        Err(e) => {
            for p in &made {
                let _ = std::fs::remove_file(p);
            }
            return Err(e);
        }
    };
    let mut done = finish(home, mods, &ready, &record, before, files)?;
    done.restored = restored;
    Ok(done)
}

/// Matches a local import preview against the online catalog (curated top-level DLL/ASI first,
/// then unique normalized id/name match).
pub fn match_catalog_entry<'a>(preview: &LocalPreview, catalog: &'a [Entry]) -> Option<&'a Entry> {
    // 1. Check curated entries by top-level DLL/ASI filename.
    for c in curated() {
        let hit = c.files.iter().any(|(f, _)| {
            !f.contains('/') && preview.entries.iter().any(|e| e.eq_ignore_ascii_case(f))
        });
        if hit
            && let Some(e) = catalog.iter().find(|e| e.id == c.id && !e.incompatible && !e.redundant)
        {
            return Some(e);
        }
    }
    // 2. Unique catalog match by id or slugified name.
    let mut matches = catalog.iter().filter(|e| {
        !e.incompatible && !e.redundant && (e.id.eq_ignore_ascii_case(&preview.id) || slug_id(&e.name) == preview.id)
    });
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}

/// Associates a mod record with a GitHub or Forgejo/Gitea repository (`new_repo == ""` unlinks).
/// If no record exists yet (an untracked manual DLL), creates one recording ONLY the top-level
/// `.dll`/`.asi` file so companion user saves are never touched on future updates.
pub fn set_record_repo(home: &Path, mods: &Path, id: &str, name: &str, version: &str, top_file: Option<&str>, new_repo: &str) -> Result<Record> {
    let path = record_path(home, id).context("a mod id the launcher does not take")?;
    let mut rec = if let Ok(text) = std::fs::read_to_string(&path) {
        Record::parse(&text).context("its record could not be read")?
    } else {
        let mut files = Vec::new();
        if let Some(f) = top_file.filter(|f| safe_rel(f) && !f.contains('/')) {
            let full = mods.join(f);
            let off = mods.join(format!("{f}{}", crate::mods::OFF));
            let disk = if full.is_file() { full } else { off };
            let sha = clancy_net::sha256_file(&disk).unwrap_or_default();
            files.push((f.to_owned(), sha));
        }
        Record { id: id.to_owned(), name: name.to_owned(), tag: version.to_owned(), files, ..Record::default() }
    };
    rec.repo = new_repo.to_owned();
    if rec.name.is_empty() && !name.is_empty() && (new_repo.is_empty() || new_repo.starts_with("https://")) {
        rec.name = name.to_owned();
    }
    std::fs::create_dir_all(records_dir(home))?;
    std::fs::write(&path, rec.text())?;
    Ok(rec)
}

fn is_loose_managed(rec: &Record) -> bool {
    !rec.files.is_empty()
        && !rec.files.iter().any(|(f, _)| {
            let lower = f.to_ascii_lowercase();
            lower.starts_with("vise/") || lower.starts_with("packages/")
        })
}

/// Managed mods whose files currently live directly at the top level of `mods\` instead of under
/// `mods\packages\<id>\` (excluding VISE and VISE scripts).
pub fn loose_managed_mods(home: &Path) -> Vec<Record> {
    let mut loose: Vec<Record> = installed(home).into_iter().filter(is_loose_managed).collect();
    loose.sort_by(|a, b| a.id.cmp(&b.id));
    loose
}

fn move_file_safe(src: &Path, dst: &Path) -> Result<bool> {
    if !src.is_file() {
        return Ok(false);
    }
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if std::fs::rename(src, dst).is_err() {
        std::fs::copy(src, dst).with_context(|| format!("moving {} to {}", src.display(), dst.display()))?;
        std::fs::remove_file(src).with_context(|| format!("removing {}", src.display()))?;
    }
    Ok(true)
}

fn move_dir_contents(src_dir: &Path, dst_dir: &Path) -> Result<usize> {
    if !src_dir.is_dir() {
        return Ok(0);
    }
    let mut moved = 0usize;
    let Ok(entries) = std::fs::read_dir(src_dir) else {
        return Ok(0);
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let dst = dst_dir.join(entry.file_name());
        if p.is_dir() {
            moved += move_dir_contents(&p, &dst)?;
        } else if p.is_file() && move_file_safe(&p, &dst)? {
            moved += 1;
        }
    }
    let _ = std::fs::remove_dir(src_dir);
    Ok(moved)
}

/// Moves every loose managed mod (non-VISE, not yet under `mods\packages\`) into its own
/// version-independent folder `mods\packages\<id>\`, carrying companion folders, runtime saves,
/// and sibling config/log/data files along, and rewrites each mod's record.
pub fn organize_installed(home: &Path, mods: &Path) -> Result<Vec<(String, usize)>> {
    use std::collections::HashSet;
    const SIBLING_EXTS: &[&str] = &["ini", "log", "cfg", "toml", "json", "txt", "dat", "bak", "sav", "db", "tsv", "csv"];

    let all_records = installed(home);
    let loose: Vec<Record> = all_records.iter().filter(|r| is_loose_managed(r)).cloned().collect();
    let mut organized = Vec::new();

    for mut rec in loose {
        let pkg_prefix = format!("{}/{}/", crate::mods::PACKAGES_DIR, rec.id);
        let pkg_dir = mods.join(crate::mods::PACKAGES_DIR).join(&rec.id);

        let mut other_owned_files: HashSet<String> = HashSet::new();
        let mut other_owned_dirs: HashSet<String> = HashSet::new();
        for other in &all_records {
            if other.id == rec.id {
                continue;
            }
            for (f, _) in &other.files {
                other_owned_files.insert(f.to_ascii_lowercase());
                if let Some((top, _)) = f.split_once('/') {
                    other_owned_dirs.insert(top.to_ascii_lowercase());
                } else if let Some(stem) = Path::new(f).file_stem().and_then(|s| s.to_str()) {
                    other_owned_dirs.insert(stem.to_ascii_lowercase());
                }
            }
        }

        let mut rec_dirs: Vec<String> = Vec::new();
        let mut rec_dirs_seen: HashSet<String> = HashSet::new();
        let mut rec_stems: HashSet<String> = HashSet::new();
        for (rel, _) in &rec.files {
            if let Some((top, _)) = rel.split_once('/') {
                let lower = top.to_ascii_lowercase();
                if lower != crate::mods::PACKAGES_DIR && lower != "vise" && !other_owned_dirs.contains(&lower) && rec_dirs_seen.insert(lower) {
                    rec_dirs.push(top.to_owned());
                }
            } else if matches!(lower_ext(rel).as_str(), "asi" | "dll")
                && let Some(stem) = Path::new(rel).file_stem().and_then(|s| s.to_str())
            {
                rec_stems.insert(stem.to_ascii_lowercase());
            }
        }

        let mut moved = 0usize;

        // Phase A: tracked files (including disabled `.off` variants).
        for (rel, _) in &rec.files {
            let win_rel = rel.replace('/', "\\");
            let src = mods.join(&win_rel);
            let dst = pkg_dir.join(&win_rel);
            if move_file_safe(&src, &dst)? {
                moved += 1;
            }
            let off_rel = format!("{rel}{}", crate::mods::OFF);
            let off_win = off_rel.replace('/', "\\");
            if move_file_safe(&mods.join(&off_win), &pkg_dir.join(&off_win))? {
                moved += 1;
            }
        }

        // Phase B: companion folders and untracked runtime saves.
        if let Ok(entries) = std::fs::read_dir(mods) {
            for entry in entries.flatten() {
                if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                let lower = name.to_ascii_lowercase();
                if lower == crate::mods::PACKAGES_DIR || lower == "vise" || other_owned_dirs.contains(&lower) {
                    continue;
                }
                if rec_stems.contains(&lower) && rec_dirs_seen.insert(lower) {
                    rec_dirs.push(name);
                }
            }
        }
        for d in &rec_dirs {
            moved += move_dir_contents(&mods.join(d), &pkg_dir.join(d))?;
        }

        // Phase C: sibling config/log/data files at `mods\` root.
        if let Ok(entries) = std::fs::read_dir(mods) {
            for entry in entries.flatten() {
                let p = entry.path();
                if !p.is_file() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                let lower_name = name.to_ascii_lowercase();
                if other_owned_files.contains(&lower_name) {
                    continue;
                }
                let ext = lower_ext(&name);
                if !SIBLING_EXTS.contains(&ext.as_str()) {
                    continue;
                }
                let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else { continue };
                if rec_stems.contains(&stem.to_ascii_lowercase()) && move_file_safe(&p, &pkg_dir.join(&name))? {
                    moved += 1;
                }
            }
        }

        // Phase D: rewrite record with `packages/<id>/...` paths.
        for (rel, _) in &mut rec.files {
            if !rel.to_ascii_lowercase().starts_with(&pkg_prefix.to_ascii_lowercase()) {
                *rel = format!("{pkg_prefix}{rel}");
            }
        }
        if let Some(path) = record_path(home, &rec.id) {
            std::fs::create_dir_all(records_dir(home))?;
            std::fs::write(path, rec.text())?;
        }
        organized.push((rec.display_name().to_owned(), moved));
    }
    Ok(organized)
}

/// Installs a local mod and optionally links it directly to a matched catalog entry.
pub fn install_local_linked(home: &Path, mods: &Path, source: &Path, target_id: Option<&str>, catalog_link: Option<(&str, &str)>, progress: &Progress) -> Result<Installed> {
    let mut inst = install_local(home, mods, source, target_id, progress)?;
    if let Some((cat_id, cat_repo)) = catalog_link {
        // Rename record if needed (e.g. `achievements` -> `gta-vi-achievements`).
        if inst.record.id != cat_id
            && let (Some(old_path), Some(new_path)) = (record_path(home, &inst.record.id), record_path(home, cat_id))
            && !new_path.is_file()
        {
            inst.record.id = cat_id.to_owned();
            inst.record.name.clear();
            inst.record.repo = cat_repo.to_owned();
            std::fs::write(&new_path, inst.record.text())?;
            let _ = std::fs::remove_file(old_path);
        } else {
            inst.record.repo = cat_repo.to_owned();
            inst.record.name.clear();
            if let Some(p) = record_path(home, &inst.record.id) {
                std::fs::write(p, inst.record.text())?;
            }
        }
    }
    Ok(inst)
}

/// What the launcher keeps of an installed mod (`<home>\mods-installed\<id>.txt`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Record {
    pub id: String,
    pub name: String,
    pub repo: String,
    pub tag: String,
    pub asset: String,
    pub sha256: String,
    /// Each file under `mods\` (`/` between folders) and its SHA-256 as copied.
    pub files: Vec<(String, String)>,
}

impl Record {
    pub fn is_local(&self) -> bool {
        self.repo.is_empty()
    }

    pub fn display_name(&self) -> &str {
        if self.name.is_empty() { &self.id } else { &self.name }
    }

    pub fn text(&self) -> String {
        let mut t = format!("id\t{}\r\n", self.id);
        if !self.name.is_empty() {
            t.push_str(&format!("name\t{}\r\n", self.name));
        }
        t.push_str(&format!("repo\t{}\r\ntag\t{}\r\nasset\t{}\r\nsha256\t{}\r\n", self.repo, self.tag, self.asset, self.sha256));
        for (f, sha) in &self.files {
            t.push_str(&format!("file\t{f}\t{sha}\r\n"));
        }
        t
    }

    pub fn parse(text: &str) -> Option<Record> {
        let mut r = Record::default();
        for line in text.lines() {
            let f: Vec<&str> = line.split('\t').collect();
            match f.as_slice() {
                ["id", v] => r.id = (*v).to_owned(),
                ["name", v] => r.name = (*v).to_owned(),
                ["repo", v] => r.repo = (*v).to_owned(),
                ["tag", v] => r.tag = (*v).to_owned(),
                ["asset", v] => r.asset = (*v).to_owned(),
                ["sha256", v] => r.sha256 = (*v).to_owned(),
                ["file", path, sha] if safe_rel(path) => r.files.push(((*path).to_owned(), (*sha).to_owned())),
                _ => {}
            }
        }
        (!r.id.is_empty()).then_some(r)
    }
}

/// A path under `mods\` that stays in it.
fn safe_rel(rel: &str) -> bool {
    !rel.is_empty() && !rel.starts_with('/') && !rel.contains(':') && !rel.contains('\\') && !rel.split('/').any(|p| p.is_empty() || p == ".." || p == ".")
}

pub fn records_dir(home: &Path) -> PathBuf {
    home.join("mods-installed")
}

/// The record of `id` (an id of the catalogue: letters, digits, `-`, `_` and `.` only).
pub fn record_path(home: &Path, id: &str) -> Option<PathBuf> {
    (!id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) && !id.starts_with('.')).then(|| records_dir(home).join(format!("{id}.txt")))
}

/// The mods installed from here.
pub fn installed(home: &Path) -> Vec<Record> {
    let Ok(dir) = std::fs::read_dir(records_dir(home)) else { return Vec::new() };
    dir.flatten().filter_map(|e| Record::parse(&std::fs::read_to_string(e.path()).ok()?)).collect()
}

/// Whether one of a mod's files says it may use the network: the name of a network library in it.
pub fn uses_network(path: &Path) -> bool {
    let Ok(bytes) = std::fs::read(path) else { return false };
    let lower: Vec<u8> = bytes.iter().map(u8::to_ascii_lowercase).collect();
    NETWORK_LIBS.iter().any(|lib| lower.windows(lib.len()).any(|w| w == lib.as_bytes()))
}

/// What an install did, for the page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Installed {
    pub record: Record,
    /// Each `.dll`/`.asi` and its signer ("" where it is not signed).
    pub signers: Vec<(String, String)>,
    pub network: bool,
    /// The keys written for it (a verified mod's).
    pub keys: Vec<String>,
    /// Its files of code changed since its earlier install, put back as the release's.
    pub restored: Vec<String>,
}

fn say(progress: &Progress, text: String) {
    if let Ok(mut p) = progress.lock() {
        *p = text;
    }
}

/// A mod ready to be copied: its file downloaded and checked, its plan made and unpacked (in a
/// folder of `%TEMP%`, taken away with it).
pub struct Prepared {
    entry: Entry,
    curated: Option<&'static Curated>,
    tag: String,
    asset: String,
    sha256: String,
    plan: Plan,
    from: PathBuf,
    work: PathBuf,
    allow_untracked: bool,
    prefix: String,
}

impl Drop for Prepared {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.work);
    }
}

/// The mod `entry` made ready from its release: the file downloaded, its SHA-256 checked against
/// the release's (or the one fixed for a verified mod), the plan of [`plan`] unpacked by `tar`
/// (nothing run), and no file of `mods` in the way that is not this mod's.
pub fn prepare(home: &Path, mods: &Path, entry: &Entry, progress: &Progress) -> Result<Prepared> {
    prepare_with(home, mods, entry, false, false, progress)
}

/// Like [`prepare`], optionally bypassing a curated pin to install the latest release
/// (when `use_latest` is true and [`can_update_past_curated`] permits it) and optionally
/// allowing untracked files already in `mods\` (for custom-linked external mods).
pub fn prepare_with(home: &Path, mods: &Path, entry: &Entry, use_latest: bool, allow_untracked: bool, progress: &Progress) -> Result<Prepared> {
    let mut report = DiagReport::new(if allow_untracked { "url-install" } else { "catalog-install" }, entry.repo.clone());
    let res = prepare_with_inner(home, mods, entry, use_latest, allow_untracked, progress, &mut report);
    if let Err(e) = &res {
        write_diag_log(home, &report, &format!("{e:#}"));
    }
    res
}

fn prepare_with_inner(home: &Path, mods: &Path, entry: &Entry, use_latest: bool, allow_untracked: bool, progress: &Progress, report: &mut DiagReport) -> Result<Prepared> {
    // A mod of the curated list (verified, or kept for its files) by its fixed files.
    let cfg_curated = curated_of(&entry.id).filter(|c| c.repo.eq_ignore_ascii_case(&entry.repo));
    let curated = if use_latest && can_update_past_curated(&entry.id) { None } else { cfg_curated };
    if entry.redundant {
        bail!("{} does what the launcher does itself", entry.name);
    }
    if entry.incompatible {
        bail!("{} runs on a loader Clancy does not start", entry.name);
    }
    record_path(home, &entry.id).context("a mod id the launcher does not take")?;
    say(progress, format!("{}: {}", entry.name, split_forge(&entry.repo).map_or_else(|| "GitHub".to_owned(), |(h, _)| h)));
    let release = read_release(&clancy_net::text(&release_url(&entry.repo, curated.map(|c| c.tag.as_str())))?, &entry.repo).context("the release answer could not be read")?;
    report.set_release(&release);
    let asset = pick_asset(&release, curated).context("the release has no file the launcher installs (a .zip, or a .asi or .dll)")?.clone();
    report.selected_asset = Some(asset.name.clone());
    if asset.size > ASSET_MOST {
        bail!("{} is {} MB, more than the launcher takes", asset.name, asset.size >> 20);
    }
    if !safe_rel(&asset.name) || asset.name.contains('/') {
        bail!("a file name the launcher does not take: {}", asset.name);
    }
    let want = match (curated, &asset.sha256) {
        (Some(c), _) => c.sha256.clone(),
        (None, Some(sha)) => sha.clone(),
        (None, None) => {
            let sums = sums_asset(&release).context("the release publishes no SHA-256 of its file: not installed")?;
            sum_of(&clancy_net::text(&sums.url)?, &asset.name).context("the release's checksums do not name its file: not installed")?
        }
    };
    let work = std::env::temp_dir().join(format!("clancy-mod-{}-{}", entry.id, std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work)?;
    let mut ready = Prepared { entry: entry.clone(), curated: cfg_curated, tag: release.tag.clone(), asset: asset.name.clone(), sha256: want.clone(), plan: Vec::new(), from: work.clone(), work: work.clone(), allow_untracked, prefix: String::new() };
    let file = work.join(&asset.name);
    clancy_net::download_at_most(&asset.url, &file, ASSET_MOST, |done, _| say(progress, format!("{}: {} MB", asset.name, done >> 20)))?;
    let got = clancy_net::sha256_file(&file)?;
    if !got.eq_ignore_ascii_case(&want) {
        bail!("the SHA-256 of {} is {got}, not the release's {want}: not installed", asset.name);
    }
    let mut declared: Vec<(String, u64)> = Vec::new();
    if lower_ext(&asset.name) == "zip" {
        let members = zip_members(&std::fs::read(&file)?).context("the package is not a zip the launcher reads (or has a link in it)")?;
        report.set_members(&members);
        declared = members.iter().map(|m| (m.name.clone(), m.size)).collect();
        ready.plan = match curated {
            Some(c) => plan_curated(&members, c),
            None if allow_untracked => plan_local(&members),
            None => plan(&members),
        }
        .map_err(anyhow::Error::msg)?;
        let out = work.join("x");
        let names: Vec<String> = ready.plan.iter().map(|(k, _)| k.clone()).collect();
        clancy_net::unzip(&file, &out, &names)?;
        ready.from = out;
    } else {
        if never_copied(&asset.name) {
            bail!("{} is not a file the launcher copies", asset.name);
        }
        let dest = if lower_ext(&asset.name) == "luau" { format!("vise/scripts/{}", asset.name) } else { asset.name.clone() };
        ready.plan = vec![(asset.name.clone(), dest)];
    }
    let prefix = target_prefix(home, mods, &entry.id, &ready.plan);
    apply_prefix(&mut ready.plan, &prefix);
    ready.prefix = prefix;
    // Something that runs: a library, or a script VISE runs (a mod on it may be a script alone).
    let runs = |rel: &str| matches!(lower_ext(rel).as_str(), "asi" | "dll") || (rel.starts_with("vise/scripts/") && lower_ext(rel) == "luau");
    if !ready.plan.iter().any(|(_, rel)| runs(rel)) {
        bail!("the package has no .asi nor .dll to install");
    }
    let mut bytes = 0u64;
    for (kept, rel) in &ready.plan {
        let got = ready.from.join(kept.replace('/', "\\"));
        if !got.is_file() {
            bail!("{kept} was not unpacked");
        }
        // Each file and its folders plain ones as unpacked: no link nor junction.
        if !plain_path(&ready.from, kept) {
            bail!("{kept} is a link: not installed");
        }
        // What came out, not what the zip said: no file larger than it said, and not too much.
        let len = std::fs::metadata(&got)?.len();
        if declared.iter().find(|(n, _)| n == kept).is_some_and(|(_, size)| len > *size) {
            bail!("{kept} is larger than its package says: not installed");
        }
        bytes += len;
        if bytes > BYTES_MOST {
            bail!("the package unpacks to more than {} MB: not installed", BYTES_MOST >> 20);
        }
        // A library at mods\'s top with the name of one of Windows' own would stand in for it.
        if !rel.contains('/') && lower_ext(rel) == "dll" && system_library(rel) {
            bail!("{rel} has the name of one of Windows' libraries: not installed");
        }
        // A verified mod's files each as they were looked at.
        if let Some((_, sha)) = curated.and_then(|c| c.files.iter().find(|(f, _)| f == rel))
            && !clancy_net::sha256_file(&got).is_ok_and(|g| g.eq_ignore_ascii_case(sha))
        {
            bail!("{rel} is not the file that was verified: not installed");
        }
    }
    if allow_untracked {
        let records = installed(home);
        for (_, rel) in &ready.plan {
            if let Some(other) = records.iter().find(|r| r.id != entry.id && r.files.iter().any(|(f, _)| f.eq_ignore_ascii_case(rel))) {
                bail!("{rel} is {}'s: not installed", other.id);
            }
        }
    } else {
        in_the_way(home, mods, &entry.id, &ready.plan)?;
    }
    Ok(ready)
}

/// Whether `rel` under `base`, and each of its folders, is a plain file or folder: not a link nor a
/// junction (a reparse point).
fn plain_path(base: &Path, rel: &str) -> bool {
    use std::os::windows::fs::MetadataExt;
    const REPARSE_POINT: u32 = 0x400;
    let mut at = base.to_path_buf();
    rel.split('/').all(|part| {
        at.push(part);
        std::fs::symlink_metadata(&at).is_ok_and(|m| !m.file_type().is_symlink() && m.file_attributes() & REPARSE_POINT == 0)
    })
}

/// Whether Windows has a library of this name in its own folder.
fn system_library(name: &str) -> bool {
    let system = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from("C:\\Windows"), PathBuf::from);
    system.join("System32").join(name).is_file()
}

/// A file of `plan` in the way: one in `mods` that is not this mod's (another mod's, the player's),
/// or one another installed mod's record names.
fn in_the_way(home: &Path, mods: &Path, id: &str, plan: &Plan) -> Result<()> {
    let records = installed(home);
    let ours = |rel: &str| records.iter().any(|r| r.id == id && r.files.iter().any(|(f, _)| f.eq_ignore_ascii_case(rel)));
    for (_, rel) in plan {
        if let Some(other) = records.iter().find(|r| r.id != id && r.files.iter().any(|(f, _)| f.eq_ignore_ascii_case(rel))) {
            bail!("{rel} is {}'s: not installed", other.id);
        }
        let to = mods.join(rel.replace('/', "\\"));
        if (to.exists() || to.with_file_name(format!("{}{}", file_name(&to), crate::mods::OFF)).exists()) && !ours(rel) {
            bail!("{rel} is already in the mods folder and is not this mod's: not installed");
        }
    }
    Ok(())
}

/// A prepared mod copied into `mods`: its `.ini` of an earlier install kept (and backed up), the
/// files of that install the new one has no more taken out, a verified mod's keys written, its
/// record kept.
pub fn commit(home: &Path, mods: &Path, ready: &Prepared) -> Result<Installed> {
    let res = commit_inner(home, mods, ready);
    if let Err(e) = &res {
        let mut report = DiagReport::new("commit", ready.entry.repo.clone());
        report.release_tag = Some(ready.tag.clone());
        report.selected_asset = Some(ready.asset.clone());
        write_diag_log(home, &report, &format!("{e:#}"));
    }
    res
}

fn commit_inner(home: &Path, mods: &Path, ready: &Prepared) -> Result<Installed> {
    let record = record_path(home, &ready.entry.id).context("a mod id the launcher does not take")?;
    if ready.allow_untracked {
        let records = installed(home);
        for (_, rel) in &ready.plan {
            if let Some(other) = records.iter().find(|r| r.id != ready.entry.id && r.files.iter().any(|(f, _)| f.eq_ignore_ascii_case(rel))) {
                bail!("{rel} is {}'s: not installed", other.id);
            }
        }
    } else {
        in_the_way(home, mods, &ready.entry.id, &ready.plan)?;
    }
    let before = std::fs::read_to_string(&record).ok().and_then(|t| Record::parse(&t));
    if let Some(b) = &before {
        backup_inis(home, mods, b);
    }
    if ready.allow_untracked {
        backup_existing_inis(home, mods, &ready.entry.id, &ready.plan);
    }
    // The files this copy makes that were not there, taken out again if it fails half way.
    let mut made: Vec<PathBuf> = Vec::new();
    let copied = copy_plan(mods, ready, before.as_ref(), &mut made);
    let (files, restored) = match copied {
        Ok(done) => done,
        Err(e) => {
            for p in &made {
                let _ = std::fs::remove_file(p);
            }
            return Err(e);
        }
    };
    let mut done = finish(home, mods, ready, &record, before, files)?;
    done.restored = restored;
    Ok(done)
}

/// The plan's files copied into `mods` (each that was not there put in `made`): each and its SHA-256.
/// [`copy_plan`]'s files with their SHA-256, and the files of code it put back.
type Copied = (Vec<(String, String)>, Vec<String>);

/// A file that runs (a library, a plugin, a script): never left as someone else changed it.
fn is_code(rel: &str) -> bool {
    matches!(lower_ext(rel).as_str(), "dll" | "asi" | "luau")
}

/// The plan's files copied into `mods` (each that was not there put in `made`): each and its SHA-256,
/// and the files of code that were changed since and put back as the release's.
fn copy_plan(mods: &Path, ready: &Prepared, before: Option<&Record>, made: &mut Vec<PathBuf>) -> Result<Copied> {
    let mut files = Vec::new();
    let mut restored = Vec::new();
    for (kept, rel) in &ready.plan {
        let src = ready.from.join(kept.replace('/', "\\"));
        let on = mods.join(rel.replace('/', "\\"));
        // One the player turned off (`.off`) stays off.
        let off = on.with_file_name(format!("{}{}", file_name(&on), crate::mods::OFF));
        let to = if !on.exists() && off.is_file() { off } else { on };
        // Changed since the earlier install (its SHA-256 no more the one recorded).
        let changed = before.and_then(|b| b.files.iter().find(|(f, _)| f.eq_ignore_ascii_case(rel))).is_some_and(|(_, sha)| {
            to.is_file() && !sha.is_empty() && !clancy_net::sha256_file(&to).is_ok_and(|now| now.eq_ignore_ascii_case(sha))
        });
        // The player's settings and data stay the player's (an .ini, a menu's settings, its words); a
        // file of code is put back as the release's, and said.
        let keep = !is_code(rel) && ((lower_ext(rel) == "ini" && to.exists()) || changed);
        if changed && is_code(rel) {
            restored.push(rel.clone());
        }
        if !keep {
            if let Some(dir) = to.parent() {
                std::fs::create_dir_all(dir)?;
            }
            if !to.exists() {
                made.push(to.clone());
            }
            std::fs::copy(&src, &to).with_context(|| format!("copying {}", to.display()))?;
        }
        files.push((rel.clone(), clancy_net::sha256_file(&to).unwrap_or_default()));
    }
    Ok((files, restored))
}

/// The rest of a commit, the files copied: the earlier install's files it has no more taken out,
/// a verified mod's settings written (the files the launcher made recorded too), the record kept.
fn finish(home: &Path, mods: &Path, ready: &Prepared, record: &Path, before: Option<Record>, mut files: Vec<(String, String)>) -> Result<Installed> {
    if let Some(b) = &before {
        for (rel, _) in b.files.iter().filter(|(f, _)| !files.iter().any(|(n, _)| n.eq_ignore_ascii_case(f))) {
            remove_file(mods, rel);
        }
    }
    let cfg_root = if ready.prefix.is_empty() { mods.to_path_buf() } else { mods.join(ready.prefix.replace('/', "\\")) };
    let cfg_files: Vec<String> = ready
        .curated
        .map(|c| c.cfg.iter().map(|(f, _)| if ready.prefix.is_empty() || f.to_ascii_lowercase().starts_with("vise/") { f.clone() } else { format!("{}{f}", ready.prefix) }).collect())
        .unwrap_or_default();
    // Those that were there before this install (the player's, an earlier install's) are not made here.
    let there: Vec<bool> = cfg_files.iter().map(|f| mods.join(f.replace('/', "\\")).exists()).collect();
    let earlier = |f: &str| before.as_ref().is_some_and(|b| b.files.iter().any(|(n, _)| n.eq_ignore_ascii_case(f)));
    let keys = ready.curated.map(|c| write_cfg(&cfg_root, c)).unwrap_or_default();
    // The settings files the launcher made are the mod's too: Remove takes them out (never one that
    // was there before, unless an earlier install of this mod made it).
    for (file, was) in cfg_files.iter().zip(there) {
        if (!was || earlier(file)) && !files.iter().any(|(f, _)| f.eq_ignore_ascii_case(file)) && mods.join(file.replace('/', "\\")).is_file() {
            files.push((file.clone(), clancy_net::sha256_file(&mods.join(file.replace('/', "\\"))).unwrap_or_default()));
        }
    }
    let keep_name = ready.entry.repo.is_empty()
        || ready.entry.repo.starts_with("https://")
        || before.as_ref().is_some_and(|b| !b.name.is_empty());
    let rec = Record {
        id: ready.entry.id.clone(),
        name: if keep_name { ready.entry.name.clone() } else { String::new() },
        repo: ready.entry.repo.clone(),
        tag: ready.tag.clone(),
        asset: ready.asset.clone(),
        sha256: ready.sha256.clone(),
        files,
    };
    std::fs::create_dir_all(records_dir(home))?;
    std::fs::write(record, rec.text())?;
    let (signers, network) = looked_at(mods, &rec);
    Ok(Installed { record: rec, signers, network, keys, restored: Vec::new() })
}

/// The signer of each `.dll`/`.asi` of an installed mod ("" where it is not signed), and whether
/// one names a network library.
pub fn looked_at(mods: &Path, rec: &Record) -> (Vec<(String, String)>, bool) {
    let libs: Vec<PathBuf> = rec.files.iter().filter(|(f, _)| matches!(lower_ext(f).as_str(), "asi" | "dll")).map(|(f, _)| mods.join(f.replace('/', "\\"))).collect();
    let signers = libs.iter().map(|p| (file_name(p), clancy_net::signer(p).unwrap_or_default())).collect();
    (signers, libs.iter().any(|p| uses_network(p)))
}

/// Mods installed together (a mod and the ones it needs, those first): each made ready before any
/// is copied, so that one that does not pass leaves none installed; one that fails while copying
/// takes out those copied before it.
pub fn install_all(home: &Path, mods: &Path, entries: &[Entry], progress: &Progress) -> Result<Vec<Installed>> {
    let triples: Vec<(Entry, bool, bool)> = entries.iter().cloned().map(|e| (e, false, false)).collect();
    install_all_with(home, mods, &triples, progress)
}

/// Like [`install_all`], with per-entry flags `(entry, use_latest, allow_untracked)`.
pub fn install_all_with(home: &Path, mods: &Path, entries: &[(Entry, bool, bool)], progress: &Progress) -> Result<Vec<Installed>> {
    let mut ready: Vec<Prepared> = Vec::new();
    for (e, use_latest, allow_untracked) in entries {
        let r = prepare_with(home, mods, e, *use_latest, *allow_untracked, progress).with_context(|| e.name.clone())?;
        // Two mods of the same install never write the same file.
        if let Some((rel, other)) = r.plan.iter().find_map(|(_, rel)| ready.iter().find(|o| o.plan.iter().any(|(_, x)| x.eq_ignore_ascii_case(rel))).map(|o| (rel.clone(), o.entry.name.clone()))) {
            bail!("{} and {other} both have {rel}: neither is installed", e.name);
        }
        ready.push(r);
    }
    let had: Vec<bool> = ready.iter().map(|r| record_path(home, &r.entry.id).is_some_and(|p| p.is_file())).collect();
    let mut done: Vec<Installed> = Vec::new();
    for r in &ready {
        match commit(home, mods, r) {
            Ok(i) => done.push(i),
            Err(e) => {
                // Those installed now taken out again; an update of one installed before is left
                // as it now is (its earlier files are not kept to put back).
                for (i, was) in done.iter().zip(&had) {
                    if !was {
                        let _ = remove(home, mods, &i.record.id);
                    }
                }
                return Err(e.context(r.entry.name.clone()));
            }
        }
    }
    Ok(done)
}

/// The mods of `catalog` that `entry` says it needs ("needs X", "requires X", "an addon for X", "a
/// plugin of X"), by their names in its description.
pub fn needs(entry: &Entry, catalog: &[Entry]) -> Vec<String> {
    if let Some(c) = curated_of(&entry.id).filter(|c| c.repo.eq_ignore_ascii_case(&entry.repo)) {
        return c.needs.iter().cloned().collect();
    }
    let text = entry.description.to_ascii_lowercase();
    let cues = ["needs", "requires", "require", "addon", "add-on", "plugin", "for"];
    catalog
        .iter()
        .filter(|other| other.id != entry.id && other.name.len() > 3 && !other.redundant)
        .filter(|other| {
            let name = other.name.to_ascii_lowercase();
            text.match_indices(&name).any(|(at, _)| {
                let after = text[at + name.len()..].chars().next();
                let before = text[..at].chars().next_back();
                let word = !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric);
                let lead = &text[text[..at].char_indices().rev().nth(40).map_or(0, |(i, _)| i)..at];
                word && cues.iter().any(|c| lead.split(|ch: char| !ch.is_alphanumeric() && ch != '-').any(|w| w == *c))
            })
        })
        .map(|other| other.id.clone())
        .collect()
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// `rel` under `mods` deleted (or its turned-off copy), and its folders left empty under `mods`.
fn remove_file(mods: &Path, rel: &str) {
    if !safe_rel(rel) {
        return;
    }
    let path = mods.join(rel.replace('/', "\\"));
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_file_name(format!("{}{}", file_name(&path), crate::mods::OFF)));
    let mut dir = path.parent().map(Path::to_path_buf);
    while let Some(d) = dir {
        if d == mods || !d.starts_with(mods) || std::fs::remove_dir(&d).is_err() {
            break;
        }
        dir = d.parent().map(Path::to_path_buf);
    }
}

/// The `.ini` files of `record` copied to `<home>\backups\mods\<id>-<stamp>\`.
fn backup_inis(home: &Path, mods: &Path, record: &Record) {
    let to = home.join("backups").join("mods").join(format!("{}-{}", record.id, crate::paths::stamp_now()));
    for (rel, _) in record.files.iter().filter(|(f, _)| lower_ext(f) == "ini") {
        let src = mods.join(rel.replace('/', "\\"));
        if src.is_file() {
            let dst = to.join(rel.replace('/', "\\"));
            if let Some(d) = dst.parent() {
                let _ = std::fs::create_dir_all(d);
            }
            let _ = std::fs::copy(&src, &dst);
        }
    }
}

/// Copies any `.ini` file from `plan` that already exists in `mods\` into `<home>\backups\mods\<id>-<stamp>\`.
fn backup_existing_inis(home: &Path, mods: &Path, id: &str, plan: &Plan) {
    let to = home.join("backups").join("mods").join(format!("{id}-{}", crate::paths::stamp_now()));
    for (_, rel) in plan.iter().filter(|(_, f)| lower_ext(f) == "ini") {
        let src = mods.join(rel.replace('/', "\\"));
        if src.is_file() {
            let dst = to.join(rel.replace('/', "\\"));
            if let Some(d) = dst.parent() {
                let _ = std::fs::create_dir_all(d);
            }
            let _ = std::fs::copy(&src, &dst);
        }
    }
}

/// The mod `id` taken out: its `.ini` kept in the backups, then exactly the files of its record
/// deleted, and its record.
pub fn remove(home: &Path, mods: &Path, id: &str) -> Result<Vec<String>> {
    let path = record_path(home, id).context("a mod id the launcher does not take")?;
    let record = Record::parse(&std::fs::read_to_string(&path)?).context("its record could not be read")?;
    backup_inis(home, mods, &record);
    for (rel, _) in &record.files {
        remove_file(mods, rel);
    }
    std::fs::remove_file(&path)?;
    Ok(record.files.into_iter().map(|(f, _)| f).collect())
}

/// A verified mod's settings written under `mods`: an empty file made where it is missing; a line
/// set where its key is missing or still the mod's own default ([`MOD_DEFAULTS`]), and always where
/// it turns an update off (a mod that updates itself would leave what was verified). The lines
/// written.
fn write_cfg(mods: &Path, c: &Curated) -> Vec<String> {
    let mut done = Vec::new();
    // The section the lines that follow it go in (each file its own).
    let mut section: Option<(&str, &str)> = None;
    for (file, line) in &c.cfg {
        let path = mods.join(file.replace('/', "\\"));
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = Some((file.as_str(), name));
            continue;
        }
        let in_section = section.filter(|(f, _)| *f == file.as_str()).map(|(_, s)| s);
        if line == EMPTY {
            if !path.exists() && path.parent().is_some_and(|d| std::fs::create_dir_all(d).is_ok()) && std::fs::write(&path, b"").is_ok() {
                done.push(file.clone());
            }
            continue;
        }
        let Some((key, value)) = line.split_once('=').map(|(k, v)| (k.trim(), v.trim())) else { continue };
        // One there that cannot be read (held by another program) is left as it is: written from
        // nothing, it would lose its other lines.
        if path.exists() && std::fs::read(&path).is_err() {
            continue;
        }
        let text = crate::options::read_text(&path);
        let now = match in_section {
            Some(s) => value_in_section(&text, s, key),
            None => crate::options::value_in(&text, key),
        };
        let default = MOD_DEFAULTS.iter().find(|(id, k, _)| *id == c.id && *k == key).map(|(_, _, d)| *d);
        let update = key.to_ascii_lowercase().contains("update");
        let set = match now.as_deref().map(str::trim) {
            None | Some("") => true,
            Some(v) if v == value => false,
            Some(v) => update || default.is_some_and(|d| v.eq_ignore_ascii_case(d)),
        };
        let next = match in_section {
            Some(s) => with_section_line(&text, s, key, line),
            None => with_line(&text, key, line),
        };
        if set && path.parent().is_some_and(|d| std::fs::create_dir_all(d).is_ok()) && std::fs::write(&path, next).is_ok() {
            done.push(format!("{key}={value}"));
        }
    }
    done
}

/// The lines of `section` in `text` (`[section]`, any case, to the next section): their range.
fn section_range(lines: &[String], section: &str) -> Option<(usize, usize)> {
    let start = lines.iter().position(|l| l.trim().strip_prefix('[').and_then(|l| l.strip_suffix(']')).is_some_and(|n| n.trim().eq_ignore_ascii_case(section)))?;
    let end = lines[start + 1..].iter().position(|l| l.trim_start().starts_with('[')).map_or(lines.len(), |n| start + 1 + n);
    Some((start, end))
}

fn key_of(line: &str) -> Option<&str> {
    let t = line.trim_start();
    if t.starts_with([';', '#', '[']) { None } else { t.split_once('=').map(|(k, _)| k.trim()) }
}

/// The value of `key` in `section` of `text`.
fn value_in_section(text: &str, section: &str, key: &str) -> Option<String> {
    let lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let (start, end) = section_range(&lines, section)?;
    lines[start + 1..end].iter().rev().find(|l| key_of(l).is_some_and(|k| k.eq_ignore_ascii_case(key))).and_then(|l| l.split_once('=')).map(|(_, v)| v.trim().to_owned())
}

/// `text` with `line` for `key` in `section`: in place of its line there, else at the section's end,
/// else in a new section at the file's end.
fn with_section_line(text: &str, section: &str, key: &str, line: &str) -> String {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    match section_range(&lines, section) {
        Some((start, end)) => match lines[start + 1..end].iter().rposition(|l| key_of(l).is_some_and(|k| k.eq_ignore_ascii_case(key))) {
            Some(n) => lines[start + 1 + n] = line.to_owned(),
            None => {
                // After the section's last line that is not empty.
                let at = (start + 1..end).rev().find(|&i| !lines[i].trim().is_empty()).map_or(start + 1, |i| i + 1);
                lines.insert(at, line.to_owned());
            }
        },
        None => {
            if lines.last().is_some_and(|l| !l.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push(format!("[{section}]"));
            lines.push(line.to_owned());
        }
    }
    let mut out = lines.join("\r\n");
    out.push_str("\r\n");
    out
}

/// `text` with `line` in place of the last line of `key` (or added at the end), as the curated list
/// gives it (its own spacing kept).
fn with_line(text: &str, key: &str, line: &str) -> String {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let at = lines.iter().rposition(|l| {
        let t = l.trim_start();
        !t.starts_with([';', '#', '[']) && t.split_once('=').is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case(key))
    });
    match at {
        Some(i) => lines[i] = line.to_owned(),
        None => lines.push(line.to_owned()),
    }
    let mut out = lines.join("\r\n");
    out.push_str("\r\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODS: &str = r#"{"mods": [
        {"id": "kerosene", "name": "Kerosene", "repo": "ACDevkit/Kerosene", "category": "menus", "works": [{"build": "clancy-larp", "yes": 1, "n": 1}, {"build": "other", "yes": 9, "n": 9}], "gh": {"description": "A menu", "licence": "MIT", "archived": false, "release": {"tag": "v0.14.2-alpha"}}},
        {"id": "a-mod", "name": "a mod", "repo": "x/a-mod", "category": "fun", "works": [], "gh": {"description": "Online co-op with friends"}},
        {"id": "gone", "name": "Gone", "repo": "x/gone", "category": "fun", "hidden": "gone", "gh": {}},
        {"id": "old", "name": "Old", "repo": "x/old", "category": "fun", "gh": {"archived": true}},
        {"id": "lab", "name": "Lab", "repo": "x/lab", "category": "fun", "forge": "gitlab", "gh": {}},
        {"id": "launcher", "name": "L", "repo": "x/launcher", "category": "launchers", "gh": {}},
        {"id": "copy", "name": "Copy", "repo": "Bad/Copy", "category": "fun", "gh": {}},
        {"id": "ultimate-unlocker", "name": "Unlock", "repo": "x/unlock", "category": "fixes", "gh": {}},
        {"id": "weird", "name": "W", "repo": "x/../y", "category": "fun", "gh": {}}
    ]}"#;

    #[test]
    fn the_catalogue_leaves_out_what_may_not_be_installed() {
        let flagged = flagged(r#"{"flagged": [{"id": "copies", "members": ["bad/copy", "Other/One"]}, {"id": "x", "members": []}]}"#);
        assert!(flagged.contains("bad/copy") && flagged.contains("other/one"));
        let list = catalog(MODS, &flagged, false).unwrap();
        let ids: Vec<&str> = list.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["kerosene", "a-mod", "ultimate-unlocker"], "verified first, then by name");
        let k = &list[0];
        assert!(k.verified && !k.redundant && !k.network_said);
        assert_eq!((k.works, k.licence.as_str(), k.tag.as_str()), ((1, 1), "MIT", "v0.14.2-alpha"));
        assert!(list[1].network_said && !list[1].verified);
        assert!(list[2].redundant);
        assert_eq!(catalog("not json", &flagged, false), None);
    }

    #[test]
    fn a_release_gives_only_its_own_files_with_their_digest() {
        let text = r#"{"tag_name": "v0.14.5-alpha", "assets": [
            {"name": "K.zip", "size": 10, "browser_download_url": "https://github.com/ACDevkit/Kerosene/releases/download/v0.14.5-alpha/K.zip", "digest": "sha256:499cdbd3e5a0d3d32eba5689a3531c4bdc996dbf641d42320f0de3c4d23463ea"},
            {"name": "Elsewhere.zip", "size": 1, "browser_download_url": "https://example.com/Elsewhere.zip", "digest": "sha256:00"},
            {"name": "K-SHA256SUMS.txt", "size": 1, "browser_download_url": "https://github.com/acdevkit/kerosene/releases/download/v0.14.5-alpha/K-SHA256SUMS.txt"}
        ]}"#;
        let pinned = curated_of("kerosene").unwrap();
        let text = text.replace("499cdbd3e5a0d3d32eba5689a3531c4bdc996dbf641d42320f0de3c4d23463ea", &pinned.sha256.to_ascii_lowercase());
        let r = read_release(&text, "ACDevkit/Kerosene").unwrap();
        assert_eq!(r.tag, "v0.14.5-alpha");
        assert_eq!(r.assets.len(), 2, "a file elsewhere is left out");
        assert_eq!(pick_asset(&r, Some(pinned)).map(|a| a.name.as_str()), Some("K.zip"), "a verified mod's file is the one of its SHA-256");
        assert_eq!(pick_asset(&r, None).map(|a| a.name.as_str()), Some("K.zip"));
        assert_eq!(sums_asset(&r).map(|a| a.name.as_str()), Some("K-SHA256SUMS.txt"));
        let other = Release { tag: "1".into(), assets: vec![Asset { name: "X.zip".into(), url: String::new(), size: 1, sha256: Some("AB".repeat(32)) }] };
        assert_eq!(pick_asset(&other, Some(pinned)), None, "no file of the fixed SHA-256: nothing");
        let proxy = Release { tag: "1".into(), assets: vec![Asset { name: "xinput1_4.dll".into(), url: String::new(), size: 1, sha256: None }] };
        assert_eq!(pick_asset(&proxy, None), None);
    }

    #[test]
    fn a_checksum_file_names_its_files() {
        let h = "ab".repeat(32);
        assert_eq!(sum_of(&format!("{h}  K.zip\n{}  Other.zip\n", "cd".repeat(32)), "K.zip"), Some(h.to_uppercase()));
        assert_eq!(sum_of(&format!("{h} *K.zip\n"), "K.zip"), Some(h.to_uppercase()));
        assert_eq!(sum_of(&format!("{h}\n"), "K.zip"), Some(h.to_uppercase()), "a file of one hash");
        assert_eq!(sum_of(&format!("{h}  Other.zip\n{h}  More.zip\n"), "K.zip"), None);
        assert_eq!(sum_of("nope  K.zip\n", "K.zip"), None);
    }

    fn members(names: &[&str]) -> Vec<Member> {
        names.iter().map(|n| Member { name: (*n).to_owned(), size: 10 }).collect()
    }

    #[test]
    fn only_the_mods_files_are_taken_from_a_package() {
        // As Kerosene's: mods\ with the mod, its loader and its folder; a proxy and SDL3 beside.
        let p = plan(&members(&[
            "README.md",
            "install.bat",
            "bin/xinput1_4.dll",
            "sdl3/SDL3.dll",
            "mods/",
            "mods/ViceHook.dll",
            "mods/Kerosene.asi",
            "mods/readme.txt",
            "mods/Kerosene/settings.ini",
            "mods/Kerosene/scripts/a.lua",
            "mods/Kerosene/tools/run.ps1",
            "mods/Kerosene/tools/setup.exe",
            "mods/Kerosene/dxgi.dll",
        ]))
        .unwrap();
        let rel: Vec<&str> = p.iter().map(|(_, r)| r.as_str()).collect();
        assert_eq!(rel, ["ViceHook.dll", "Kerosene.asi", "Kerosene/settings.ini", "Kerosene/scripts/a.lua"]);
        assert_eq!(p[0].0, "mods/ViceHook.dll");
        // Files at the package's top, a folder around them.
        let p = plan(&members(&["Pack-1.0/Thing.asi", "Pack-1.0/Thing/data.json", "Pack-1.0/notes.txt"])).unwrap();
        assert_eq!(p.iter().map(|(_, r)| r.as_str()).collect::<Vec<_>>(), ["Thing.asi", "Thing/data.json"]);
        // Nothing to install, or a name that climbs out.
        assert!(plan(&members(&["install.bat", "bin/xinput1_4.dll"])).is_err());
        assert!(plan(&members(&["../evil.asi"])).is_err());
        assert!(plan(&members(&["C:/evil.asi"])).is_err());
        assert!(plan(&members(&["a/./b.asi"])).is_err());
        // Too many files.
        let many: Vec<String> = (0..=FILES_MOST).map(|i| format!("m/x/{i}.txt")).chain(["m/a.asi".to_owned()]).collect();
        assert!(plan(&many.iter().map(|n| Member { name: n.clone(), size: 1 }).collect::<Vec<_>>()).is_err());
    }

    /// A zip made by hand: its central directory read back.
    #[test]
    fn a_zips_index_is_read_without_unpacking() {
        fn zip(names: &[&str]) -> Vec<u8> {
            let mut body = Vec::new();
            let mut dir = Vec::new();
            for n in names {
                let off = body.len() as u32;
                body.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
                body.extend_from_slice(&[0; 22]);
                body.extend_from_slice(&(n.len() as u16).to_le_bytes());
                body.extend_from_slice(&0u16.to_le_bytes());
                body.extend_from_slice(n.as_bytes());
                dir.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
                dir.extend_from_slice(&[0; 4]);
                dir.extend_from_slice(&0u16.to_le_bytes()); // flags
                dir.extend_from_slice(&[0; 10]);
                dir.extend_from_slice(&0u32.to_le_bytes()); // compressed
                dir.extend_from_slice(&7u32.to_le_bytes()); // size
                dir.extend_from_slice(&(n.len() as u16).to_le_bytes());
                dir.extend_from_slice(&[0; 12]);
                dir.extend_from_slice(&off.to_le_bytes());
                dir.extend_from_slice(n.as_bytes());
            }
            let at = body.len() as u32;
            let mut out = body;
            out.extend_from_slice(&dir);
            out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
            out.extend_from_slice(&[0; 4]);
            out.extend_from_slice(&(names.len() as u16).to_le_bytes());
            out.extend_from_slice(&(names.len() as u16).to_le_bytes());
            out.extend_from_slice(&(dir.len() as u32).to_le_bytes());
            out.extend_from_slice(&at.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out
        }
        let m = zip_members(&zip(&["mods/a.asi", "mods/b/"])).unwrap();
        assert_eq!(m, [Member { name: "mods/a.asi".into(), size: 7 }, Member { name: "mods/b/".into(), size: 7 }]);
        assert_eq!(zip_members(b"not a zip"), None);
        let mut cut = zip(&["a.asi"]);
        cut.truncate(cut.len() - 30);
        assert_eq!(zip_members(&cut), None);
    }

    #[test]
    fn a_record_is_kept_and_read_back_and_nothing_outside_mods_is_named() {
        let r = Record { id: "kerosene".into(), name: String::new(), repo: "ACDevkit/Kerosene".into(), tag: "v0.14.5-alpha".into(), asset: "K.zip".into(), sha256: "AB".into(), files: vec![("Kerosene.asi".into(), "X".into()), ("Kerosene/settings.ini".into(), "Y".into())] };
        assert_eq!(Record::parse(&r.text()), Some(r.clone()));
        let bad = format!("{}file\t../../evil.dll\tZ\r\nfile\tC:/x.dll\tZ\r\n", r.text());
        assert_eq!(Record::parse(&bad), Some(r));
        assert_eq!(record_path(Path::new(r"C:\c"), "../x"), None);
        assert_eq!(record_path(Path::new(r"C:\c"), "kerosene"), Some(PathBuf::from(r"C:\c\mods-installed\kerosene.txt")));
    }

    #[test]
    fn removing_deletes_exactly_its_files_and_keeps_its_ini() {
        let dir = std::env::temp_dir().join(format!("clancy-modstore-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (home, mods) = (dir.join("home"), dir.join("mods"));
        std::fs::create_dir_all(mods.join("Kerosene")).unwrap();
        for f in ["Kerosene.asi", "ViceHook.dll", "Kerosene/settings.ini", "Other.asi"] {
            std::fs::write(mods.join(f), b"x").unwrap();
        }
        std::fs::rename(mods.join("ViceHook.dll"), mods.join("ViceHook.dll.off")).unwrap();
        let r = Record { id: "kerosene".into(), files: vec![("Kerosene.asi".into(), String::new()), ("ViceHook.dll".into(), String::new()), ("Kerosene/settings.ini".into(), String::new())], ..Record::default() };
        std::fs::create_dir_all(records_dir(&home)).unwrap();
        std::fs::write(record_path(&home, "kerosene").unwrap(), r.text()).unwrap();
        assert_eq!(installed(&home).len(), 1);
        remove(&home, &mods, "kerosene").unwrap();
        assert!(mods.join("Other.asi").is_file(), "another mod's file stays");
        assert!(!mods.join("Kerosene.asi").exists() && !mods.join("ViceHook.dll.off").exists() && !mods.join("Kerosene").exists());
        assert!(mods.is_dir());
        let backups = std::fs::read_dir(home.join("backups").join("mods")).unwrap().count();
        assert_eq!(backups, 1);
        assert!(installed(&home).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_curated_list_is_read_whole_and_safe() {
        let list = curated();
        let ids: Vec<&str> = list.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "kerosene",
                "gta-vi-spotify-radio",
                "gta-vi-achievements",
                "x3gps",
                "vice-patch",
                "vicex",
                "leonida-map-tracker",
                "vise",
                "gta-6-custom-radio-station",
                "modmee-character-editor",
                "extendedshops",
                "leonida-exchange",
                "no-honor"
            ]
        );
        assert_eq!(list.iter().map(|c| c.files.len()).sum::<usize>(), 151 + 194);
        let k = curated_of("kerosene").unwrap();
        assert_eq!((k.repo.as_str(), k.tag.as_str(), k.root.as_str()), ("ACDevkit/Kerosene", "v0.15.0-alpha", "mods/"));
        assert_eq!(k.sha256, "480609EB6048BFA68319C38ED4B0310E8FF0346D68AE27D82520BC67FB3F90BC");
        assert!(k.files.iter().any(|(f, _)| f == "Kerosene/themes/keys.json") && k.files.iter().all(|(f, _)| !f.contains("xinput") && !f.contains("SDL3")));
        assert_eq!(curated_of("leonida-map-tracker").unwrap().needs.as_deref(), Some("kerosene"));
        assert_eq!(curated_of("x3gps").unwrap().root, "");
        assert!(curated_of("vice-patch").unwrap().cfg.contains(&("hexabyss-update.off".to_owned(), EMPTY.to_owned())));
        // A path that leaves the mods folder is never taken.
        let bad = read_curated(&format!("mod|x|a/b|t|-|{}|/|-\nfile|x|..\\evil.dll|{}|1\ncfg|x|C:\\w.ini|a=b\n", "ab".repeat(32), "cd".repeat(32)));
        assert!(bad[0].files.is_empty() && bad[0].cfg.is_empty());
    }

    #[test]
    fn vise_and_its_mods_are_read_with_their_members_sections_and_trust() {
        let v = curated_of("vise").unwrap();
        assert_eq!((v.repo.as_str(), v.tag.as_str()), ("letilav0/VISE", "v1.2.0"));
        assert!(v.files.iter().all(|(f, _)| f.starts_with("vise/")), "nothing of it at mods' top");
        assert!(v.files.iter().any(|(f, _)| f == "vise/vise_core.dll") && !v.files.iter().any(|(f, _)| f.contains("xinput") || f.contains("vise-mnk")));
        assert_eq!(v.members.iter().find(|(f, _)| f == "vise/vise_core.dll").map(|(_, m)| m.as_str()), Some("VISE-Runner-Bundle-1.2.0-windows-x64/vise_core.dll"));
        assert!(v.cfg.contains(&("vise/vise.ini".to_owned(), "[vise]".to_owned())) && v.cfg.contains(&("vise/vise.ini".to_owned(), "update_reminder = false".to_owned())));
        // Two mods never put the same file: a mod on VISE brings no library of VISE's own.
        let mut paths: Vec<String> = curated().iter().flat_map(|c| c.files.iter().map(|(f, _)| f.to_lowercase())).collect();
        paths.sort_unstable();
        assert!(paths.windows(2).all(|w| w[0] != w[1]));
        assert!(v.cfg.contains(&("vise/ViceHook.ini".to_owned(), "reload_key=145".to_owned())));
        for id in ["modmee-character-editor", "leonida-exchange", "no-honor", "gta-6-custom-radio-station", "extendedshops"] {
            assert_eq!(curated_of(id).unwrap().needs.as_deref(), Some("vise"), "{id}");
        }
        let verified = |id: &str| curated_of(id).is_some_and(|c| !c.unverified);
        for id in ["vise", "kerosene", "no-honor", "leonida-map-tracker"] {
            assert!(runs_scripts(id), "{id}");
        }
        assert!(!runs_scripts("vice-patch") && !runs_scripts("not-there"));
        assert!(verified("vise") && verified("no-honor") && !verified("gta-6-custom-radio-station") && !verified("extendedshops"));
        assert!(curated_of("modmee-character-editor").unwrap().cfg.contains(&("vise/plugins/modmee.ini".to_owned(), "editor_key=END".to_owned())));
        assert_eq!(curated().iter().map(|c| c.files.len()).sum::<usize>(), 345);
    }

    #[test]
    fn vise_mods_are_offered_only_where_clancy_starts_vise_and_only_those_listed() {
        let mods = r#"{"mods": [
            {"id": "vise", "name": "VISE", "repo": "letilav0/VISE", "category": "hooks", "gh": {"description": "Script extender"}},
            {"id": "no-honor", "name": "No Honor", "repo": "noburuboer/gta6-no-honor", "category": "fun", "gh": {"description": "A VISE mod"}},
            {"id": "extendedshops", "name": "Extended Shops", "repo": "iMex6K/ExtendedShops", "category": "fun", "gh": {"description": "A VISE plugin"}},
            {"id": "other", "name": "Other", "repo": "x/other", "category": "fun", "gh": {"description": "A VISE plugin"}}
        ]}"#;
        let of = |list: &[Entry], id: &str| list.iter().find(|e| e.id == id).map(|e| (e.incompatible, e.verified));
        let without = catalog(mods, &HashSet::new(), false).unwrap();
        assert!(without.iter().all(|e| e.incompatible));
        let with = catalog(mods, &HashSet::new(), true).unwrap();
        assert_eq!(of(&with, "vise"), Some((false, true)));
        assert_eq!(of(&with, "no-honor"), Some((false, true)));
        assert_eq!(of(&with, "extendedshops"), Some((false, false)), "listed for its files, not verified");
        assert_eq!(of(&with, "other"), Some((true, false)), "not listed: its files unknown");
        let shops = with.iter().find(|e| e.id == "extendedshops").unwrap();
        assert_eq!(needs(shops, &with), ["vise"]);
    }

    #[test]
    fn a_listed_mod_that_only_names_vise_is_offered_on_any_clancy() {
        let mods = r#"{"mods": [
            {"id": "leonida-map-tracker", "name": "Leonida-Map-Tracker", "repo": "dimouch-design/Leonida-Map-Tracker", "category": "other", "gh": {"description": "Collectibles on the map (ViceHook, or VISE: recommended)"}},
            {"id": "no-honor", "name": "No Honor", "repo": "noburuboer/gta6-no-honor", "category": "fun", "gh": {"description": "A script"}}
        ]}"#;
        for vise in [false, true] {
            let list = catalog(mods, &HashSet::new(), vise).unwrap();
            let of = |id: &str| list.iter().find(|e| e.id == id).map(|e| e.incompatible).unwrap();
            assert!(!of("leonida-map-tracker"), "vise {vise}");
            assert_eq!(of("no-honor"), !vise, "a mod that needs VISE: only where it starts");
        }
    }

    #[test]
    fn a_mod_not_listed_never_writes_into_vises_folder() {
        assert!(plan(&members(&["a.asi", "vise/vise_core.dll"])).is_err());
        assert!(plan(&members(&["a.asi", "VISE/plugins/x.asi"])).is_err());
        assert!(plan(&members(&["a.asi", "visea/x.txt", "vise.txt"])).is_ok(), "only the folder itself");
        // Windows drops a name's last dots and spaces: `vise.` and `vise ` are written as `vise`.
        for bad in ["x/vise./plugins/b.asi", "x/vise /plugins/b.asi", "x/vise. ./b.asi"] {
            assert!(plan(&members(&["x/a.asi", bad])).is_err(), "{bad}");
        }
    }

    /// Windows writes some names as another file or a device: a package with one is refused, in
    /// any folder, whichever mod it is.
    #[test]
    fn a_name_windows_reads_as_another_is_refused() {
        for bad in [
            "a.asi.", "a.asi ", "dir./a.asi", "dir /a.asi", "NUL", "nul.txt/a.asi", "CON.asi", "aux", "PRN.ini", "com1.dll", "LPT9.asi", "COM\u{b9}.asi", "Con .txt",
            "a.asi:zone", "a.asi::$DATA", "a<b.asi", "a|b.asi", "a\"b.asi", "a\u{1}b.asi", "a//b.asi",
        ] {
            assert!(plan(&members(&["ok.asi", bad])).is_err(), "{bad}");
        }
        for good in ["console.asi", "nullable/a.asi", "com10.asi", "lpt.asi", "aux1x.ini", ".hidden/a.asi", "a b/c d.asi", "v1.2/a.asi"] {
            assert!(windows_part(good.rsplit('/').next().unwrap()) && good.split('/').all(windows_part), "{good}");
        }
        assert!(plan(&members(&["mod/a.asi", "mod/console/x.ini", "mod/com10/y.ini"])).is_ok());
        for c in curated() {
            for (rel, _) in &c.files {
                assert!(rel.split('/').all(windows_part), "{}: {rel}", c.id);
            }
        }
    }

    #[test]
    fn every_update_line_of_the_list_turns_an_update_off() {
        for c in curated() {
            for (_, line) in &c.cfg {
                if let Some((k, v)) = line.split_once('=')
                    && k.to_ascii_lowercase().contains("update")
                {
                    assert!(["0", "false", "off"].contains(&v.trim()), "{}: {line}", c.id);
                }
            }
        }
    }

    #[test]
    fn an_update_puts_code_back_and_keeps_a_players_data_and_what_was_off() {
        let dir = std::env::temp_dir().join(format!("clancy-modupdate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (src, mods) = (dir.join("src"), dir.join("mods"));
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&mods).unwrap();
        for f in ["a.asi", "b.json", "c.asi"] {
            std::fs::write(src.join(f), b"new").unwrap();
        }
        std::fs::write(mods.join("a.asi"), b"tampered").unwrap();
        std::fs::write(mods.join("b.json"), b"player's").unwrap();
        std::fs::write(mods.join("c.asi.off"), b"old").unwrap();
        let sha = |b: &[u8]| {
            let p = dir.join("t");
            std::fs::write(&p, b).unwrap();
            clancy_net::sha256_file(&p).unwrap()
        };
        let before = Record { id: "m".into(), files: vec![("a.asi".into(), sha(b"old")), ("b.json".into(), sha(b"old")), ("c.asi".into(), sha(b"old"))], ..Record::default() };
        let plan: Plan = vec![("a.asi".into(), "a.asi".into()), ("b.json".into(), "b.json".into()), ("c.asi".into(), "c.asi".into())];
        let ready = Prepared { entry: Entry::default(), curated: None, tag: String::new(), asset: String::new(), sha256: String::new(), plan, from: src.clone(), work: dir.join("work-none"), allow_untracked: false, prefix: String::new() };
        let mut made = Vec::new();
        let (_, restored) = copy_plan(&mods, &ready, Some(&before), &mut made).unwrap();
        assert_eq!(std::fs::read(mods.join("a.asi")).unwrap(), b"new", "code put back");
        assert_eq!(restored, ["a.asi"]);
        assert_eq!(std::fs::read(mods.join("b.json")).unwrap(), b"player's", "data the player changed kept");
        assert!(!mods.join("c.asi").exists() && std::fs::read(mods.join("c.asi.off")).unwrap() == b"new", "off stays off");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_ini_sections_keys_are_written_in_their_section() {
        let t = with_section_line("", "vise", "tick_hz", "tick_hz = 60");
        assert_eq!(t, "[vise]\r\ntick_hz = 60\r\n");
        let t = with_section_line(&t, "vise", "log_level", "log_level = info");
        assert_eq!(t, "[vise]\r\ntick_hz = 60\r\nlog_level = info\r\n");
        let t = with_section_line("[other]\r\na=1\r\n\r\n[VISE]\r\nupdate_reminder = true\r\n", "vise", "update_reminder", "update_reminder = false");
        assert_eq!(t, "[other]\r\na=1\r\n\r\n[VISE]\r\nupdate_reminder = false\r\n");
        assert_eq!(value_in_section(&t, "vise", "update_reminder").as_deref(), Some("false"));
        assert_eq!(value_in_section(&t, "vise", "a"), None, "another section's key");
        let t = with_section_line("[other]\r\na=1\r\n", "keys", "reload_key", "reload_key=145");
        assert_eq!(t, "[other]\r\na=1\r\n\r\n[keys]\r\nreload_key=145\r\n");
        // Through the curated lines: the player's keys stay, an update is always off.
        let dir = std::env::temp_dir().join(format!("clancy-visecfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("vise")).unwrap();
        std::fs::write(dir.join("vise").join("vise.ini"), "[vise]\r\ntick_hz = 30\r\nupdate_reminder = true\r\n").unwrap();
        write_cfg(&dir, curated_of("vise").unwrap());
        let ini = crate::options::read_text(&dir.join("vise").join("vise.ini"));
        assert_eq!(value_in_section(&ini, "vise", "tick_hz").as_deref(), Some("30"), "the player's");
        assert_eq!(value_in_section(&ini, "vise", "update_reminder").as_deref(), Some("false"));
        assert_eq!(value_in_section(&ini, "vise", "log_level").as_deref(), Some("info"), "a missing one added");
        let hook = crate::options::read_text(&dir.join("vise").join("ViceHook.ini"));
        assert_eq!(value_in_section(&hook, "keys", "reload_key").as_deref(), Some("145"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_verified_mods_plan_is_exactly_its_files() {
        let c = Curated { id: "m".into(), root: "Pack-1/mods/".into(), files: vec![("M.asi".into(), String::new()), ("M/data.txt".into(), String::new())], ..Curated::default() };
        let p = plan_curated(&members(&["Pack-1/mods/M.asi", "Pack-1/mods/M/data.txt", "Pack-1/mods/M/extra.dll", "Pack-1/bin/xinput1_4.dll"]), &c).unwrap();
        assert_eq!(p, [("Pack-1/mods/M.asi".to_owned(), "M.asi".to_owned()), ("Pack-1/mods/M/data.txt".to_owned(), "M/data.txt".to_owned())]);
        assert!(plan_curated(&members(&["Pack-1/mods/M.asi"]), &c).is_err(), "a file missing from the package");
    }

    #[test]
    fn a_verified_mods_settings_are_written_but_the_players_own_and_updates_always_off() {
        let dir = std::env::temp_dir().join(format!("clancy-modcfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Kerosene")).unwrap();
        std::fs::write(dir.join("Kerosene").join("settings.ini"), "menu_key=F7\r\nclean_key=K\r\nupdate_check=1\r\n").unwrap();
        let set = write_cfg(&dir, curated_of("kerosene").unwrap());
        assert!(set.contains(&"menu_key=F4".to_owned()) && !set.iter().any(|k| k.starts_with("clean_key")));
        let text = crate::options::read_text(&dir.join("Kerosene").join("settings.ini"));
        assert_eq!(crate::options::value_in(&text, "menu_key").as_deref(), Some("F4"));
        assert_eq!(crate::options::value_in(&text, "clean_key").as_deref(), Some("K"), "the player's key stays");
        assert_eq!(crate::options::value_in(&text, "update_check").as_deref(), Some("0"), "an update is always turned off");
        assert!(text.contains("menu_key=F4\r\n"), "the line as the list gives it");
        assert!(write_cfg(&dir, curated_of("kerosene").unwrap()).is_empty(), "written once");
        // An empty file made; a toml line as given.
        write_cfg(&dir, curated_of("vice-patch").unwrap());
        assert_eq!(std::fs::read(dir.join("hexabyss-update.off")).unwrap().len(), 0);
        std::fs::write(dir.join("vi_radio.toml"), "volume = 3\nauto_update = on\n").unwrap();
        write_cfg(&dir, curated_of("gta-vi-spotify-radio").unwrap());
        assert_eq!(std::fs::read_to_string(dir.join("vi_radio.toml")).unwrap(), "volume = 3\r\nauto_update = off\r\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With `CLANCY_TEST_MOD_FETCH` set: the verified Kerosene fetched from its release, checked,
    /// and only its mod's files copied (nothing run), its keys set, then removed.
    /// Every mod of the list from its release, each beside the others (downloads some 100 MB: only with `CLANCY_TEST_MOD_FETCH`).
    #[test]
    fn every_listed_mod_is_fetched_and_installed_beside_the_others() {
        if std::env::var_os("CLANCY_TEST_MOD_FETCH").is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("clancy-modfetch-all-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (home, mods) = (dir.join("home"), dir.join("mods"));
        std::fs::create_dir_all(&mods).unwrap();
        let progress: Progress = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        for c in curated() {
            let entry = Entry { id: c.id.clone(), name: c.id.clone(), repo: c.repo.clone(), verified: !c.unverified, ..Entry::default() };
            let done = install_all(&home, &mods, &[entry], &progress).unwrap_or_else(|e| panic!("{}: {e:#}", c.id));
            assert_eq!((done[0].record.tag.as_str(), c.files.iter().all(|(f, _)| mods.join(f).is_file())), (c.tag.as_str(), true), "{}", c.id);
            eprintln!("{} {}", c.id, c.tag);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_verified_kerosene_is_fetched_and_only_its_files_copied() {
        if std::env::var_os("CLANCY_TEST_MOD_FETCH").is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("clancy-modfetch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (home, mods) = (dir.join("home"), dir.join("mods"));
        std::fs::create_dir_all(&mods).unwrap();
        let entry = Entry { id: "kerosene".into(), name: "Kerosene".into(), repo: "ACDevkit/Kerosene".into(), verified: true, ..Entry::default() };
        let progress: Progress = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let done = install_all(&home, &mods, &[entry], &progress).unwrap();
        let rec = &done[0].record;
        let files: Vec<&str> = rec.files.iter().map(|(f, _)| f.as_str()).collect();
        eprintln!("{files:?}\nsigners {:?}\nnetwork {}\nkeys {:?}", done[0].signers, done[0].network, done[0].keys);
        assert!(files.contains(&"ViceHook.dll") && files.contains(&"Kerosene.asi"));
        assert!(files.iter().all(|f| !f.to_ascii_lowercase().contains("xinput") && !f.to_ascii_lowercase().contains("sdl3")));
        assert!(files.iter().all(|f| !f.contains('/') || f.starts_with("Kerosene/")));
        assert_eq!(rec.tag, curated_of("kerosene").unwrap().tag);
        assert_eq!(crate::options::value_in(&crate::options::read_text(&mods.join("Kerosene").join("settings.ini")), "menu_key").as_deref(), Some("F4"));
        remove(&home, &mods, "kerosene").unwrap();
        assert_eq!(std::fs::read_dir(&mods).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_runs_on_the_unsupported_loader_is_marked_whatever_its_words() {
        let mods = r#"{"mods": [
            {"id": "a", "name": "A", "repo": "x/a", "category": "fun", "gh": {"description": "A VISE plugin."}},
            {"id": "b", "name": "B", "repo": "x/b", "category": "fun", "gh": {"description": "Shops (VISE plugin)"}},
            {"id": "c", "name": "C", "repo": "x/c", "category": "fun", "gh": {"description": "Nice", "lead": "VISE plugin for radios"}},
            {"id": "no-honor", "name": "No Honor", "repo": "x/nh", "category": "fun", "gh": {"description": "A script"}},
            {"id": "d", "name": "D", "repo": "x/d", "category": "fun", "gh": {"description": "Advise wisely: a revised menu"}},
            {"id": "menyoo-dx12-renamed", "name": "M", "repo": "JoePlenty/Menyoo-DX12", "category": "menus", "gh": {}}
        ]}"#;
        let list = catalog(mods, &HashSet::new(), false).unwrap();
        let of = |id: &str| list.iter().find(|e| e.id == id).map(|e| e.incompatible);
        assert_eq!([of("a"), of("b"), of("c"), of("no-honor"), of("d")], [Some(true), Some(true), Some(true), Some(true), Some(false)]);
        assert_eq!(of("menyoo-dx12-renamed"), None, "blocked by its repository too");
    }

    #[test]
    fn a_name_tar_would_read_as_an_option_or_a_pattern_is_refused() {
        for bad in ["--use-compress-program=cmd /c echo x & rem x.dll", "mods/-T.asi", "@list.asi", "a*.asi", "a?.asi", "[a].asi"] {
            assert!(plan(&members(&[bad, "ok.asi"])).is_err(), "{bad}");
        }
        assert!(plan(&members(&["a-b/c-d.asi"])).is_ok());
    }

    #[test]
    fn a_zip_with_a_link_is_not_read() {
        // A central directory entry made by Unix (3) whose mode is a link.
        let mut entry = Vec::new();
        entry.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        entry.extend_from_slice(&[0, 3]); // made by: Unix
        entry.extend_from_slice(&[0; 2]);
        entry.extend_from_slice(&0u16.to_le_bytes());
        entry.extend_from_slice(&[0; 10]);
        entry.extend_from_slice(&0u32.to_le_bytes());
        entry.extend_from_slice(&5u32.to_le_bytes());
        entry.extend_from_slice(&5u16.to_le_bytes());
        entry.extend_from_slice(&[0; 8]);
        entry.extend_from_slice(&(0o120_777u32 << 16).to_le_bytes());
        entry.extend_from_slice(&0u32.to_le_bytes());
        entry.extend_from_slice(b"l.dll");
        let mut zip = entry.clone();
        zip.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        zip.extend_from_slice(&[0; 4]);
        zip.extend_from_slice(&1u16.to_le_bytes());
        zip.extend_from_slice(&1u16.to_le_bytes());
        zip.extend_from_slice(&(entry.len() as u32).to_le_bytes());
        zip.extend_from_slice(&0u32.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        assert_eq!(zip_members(&zip), None);
        // The same entry as a plain file is read.
        let at = zip.len() - 22 - entry.len() + 38;
        zip[at..at + 4].copy_from_slice(&(0o100_644u32 << 16).to_le_bytes());
        assert_eq!(zip_members(&zip).map(|m| m.len()), Some(1));
    }

    #[test]
    fn a_file_another_mod_installed_is_in_the_way() {
        let dir = std::env::temp_dir().join(format!("clancy-modway-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (home, mods) = (dir.join("home"), dir.join("mods"));
        std::fs::create_dir_all(records_dir(&home)).unwrap();
        std::fs::create_dir_all(&mods).unwrap();
        let other = Record { id: "kerosene".into(), files: vec![("ViceHook.dll".into(), String::new())], ..Record::default() };
        std::fs::write(record_path(&home, "kerosene").unwrap(), other.text()).unwrap();
        let plan: Plan = vec![("ViceHook.dll".into(), "vicehook.dll".into())];
        let e = in_the_way(&home, &mods, "addon", &plan).unwrap_err();
        assert!(format!("{e}").contains("kerosene"), "{e}");
        assert!(in_the_way(&home, &mods, "kerosene", &plan).is_ok(), "its own file");
        std::fs::write(mods.join("Player.asi"), b"x").unwrap();
        assert!(in_the_way(&home, &mods, "addon", &vec![("Player.asi".into(), "Player.asi".into())]).is_err());
        assert!(plain_path(&mods, "Player.asi") && !plain_path(&mods, "Missing.asi"));
        assert!(system_library("winhttp.dll") && !system_library("ViceHook.dll"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With `CLANCY_TEST_VISE_FETCH` set: VISE and No Honor fetched from their releases, each file
    /// checked, all of them under `mods\vise\` and none at the folder's top, VISE's update check off;
    /// then both removed.
    #[test]
    fn vise_and_a_mod_on_it_are_fetched_into_their_own_folder() {
        if std::env::var_os("CLANCY_TEST_VISE_FETCH").is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("clancy-visefetch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (home, mods) = (dir.join("home"), dir.join("mods"));
        std::fs::create_dir_all(&mods).unwrap();
        let entry = |id: &str, repo: &str| Entry { id: id.into(), name: id.into(), repo: repo.into(), verified: true, ..Entry::default() };
        let progress: Progress = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let done = install_all(&home, &mods, &[entry("vise", "letilav0/VISE"), entry("no-honor", "noburuboer/gta6-no-honor")], &progress).unwrap();
        assert_eq!(done.len(), 2);
        for i in &done {
            assert!(i.record.files.iter().all(|(f, _)| f.starts_with("vise/")), "{:?}", i.record.files);
        }
        assert!(mods.join("vise").join("vise_core.dll").is_file() && !mods.join("vise").join("xinput1_4.dll").exists());
        let top: Vec<String> = std::fs::read_dir(&mods).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(top, ["vise"], "nothing at the mods folder's top");
        let ini = crate::options::read_text(&mods.join("vise").join("vise.ini"));
        assert_eq!(value_in_section(&ini, "vise", "update_reminder").as_deref(), Some("false"));
        eprintln!("vise {} files, no-honor {} files; signers {:?}", done[0].record.files.len(), done[1].record.files.len(), done[0].signers.len());
        remove(&home, &mods, "no-honor").unwrap();
        remove(&home, &mods, "vise").unwrap();
        assert_eq!(std::fs::read_dir(&mods).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_a_mod_needs_is_read_from_its_description() {
        let e = |id: &str, name: &str, d: &str| Entry { id: id.into(), name: name.into(), description: d.into(), ..Entry::default() };
        let cat = vec![e("vise", "VISE", ""), e("kerosene", "Kerosene", ""), e("ab", "AB", ""), e("prone", "Prone", "Brings back prone. Needs a loader and VISE."), e("heavy", "Heavy", "Kerosene addon that extends the fat system"), e("alone", "Alone", "A menu like Kerosene, but on its own")];
        assert_eq!(needs(&cat[3], &cat), ["vise"]);
        assert_eq!(needs(&cat[4], &cat), Vec::<String>::new(), "the cue after the name is not read");
        let h = e("heavy", "Heavy", "An addon for Kerosene: more weight");
        assert_eq!(needs(&h, &cat), ["kerosene"]);
        assert!(needs(&cat[5], &cat).is_empty());
        assert!(needs(&cat[0], &cat).is_empty());
    }

    #[test]
    fn a_network_librarys_name_in_a_file_says_it_may_use_it() {
        let dir = std::env::temp_dir().join(format!("clancy-modnet-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join("a.asi"), b"MZ....WINHTTP.dll....").unwrap();
        std::fs::write(dir.join("b.asi"), b"MZ....KERNEL32.dll....").unwrap();
        assert!(uses_network(&dir.join("a.asi")) && !uses_network(&dir.join("b.asi")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn is_newer_tag_compares_semver_and_never_downgrades() {
        assert!(is_newer_tag("v0.4.0", "v0.5.0"));
        assert!(is_newer_tag("0.4.0", "v0.5.0"));
        assert!(is_newer_tag("v1.0", "v1.0.1"));
        assert!(is_newer_tag("v1.2.0-alpha", "v1.2.0"));
        assert!(!is_newer_tag("v0.5.0", "v0.4.0"));
        assert!(!is_newer_tag("v0.5.0", "v0.5.0"));
        assert!(!is_newer_tag("v1.2.0", "v1.2.0-alpha"));
        assert!(!is_newer_tag("v1.0", ""));
        assert!(is_newer_tag("", "v1.0"));
        assert!(can_update_past_curated("x3gps"));
        assert!(!can_update_past_curated("vise"));
        assert!(!can_update_past_curated("no-honor"));
    }

    #[test]
    fn plan_local_handles_homestead_layout_and_keeps_top_level_configs() {
        let mut list = vec![
            Member { name: "homestead.dll".into(), size: 100 },
            Member { name: "mod.ini".into(), size: 10 },
            Member { name: "readme.txt".into(), size: 10 },
            Member { name: "install.bat".into(), size: 10 },
            Member { name: "xinput1_4.dll".into(), size: 10 },
        ];
        for i in 0..3500 {
            list.push(Member { name: format!("Homestead/assets/item_{i:04}.png"), size: 10 });
        }
        let p = plan_local(&list).unwrap();
        assert_eq!(p.len(), 3502, "homestead.dll + mod.ini + 3500 assets");
        assert!(p.iter().any(|(_, r)| r == "homestead.dll"));
        assert!(p.iter().any(|(_, r)| r == "mod.ini"));
        assert!(!p.iter().any(|(_, r)| r == "readme.txt" || r == "install.bat" || r == "xinput1_4.dll"));
    }

    #[test]
    fn local_import_installs_updates_preserving_ini_and_removes_cleanly() {
        let dir = std::env::temp_dir().join(format!("clancy-local-mod-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (home, mods, v1_src, v2_src) = (dir.join("home"), dir.join("mods"), dir.join("v1"), dir.join("v2"));
        std::fs::create_dir_all(v1_src.join("MyMod")).unwrap();
        std::fs::create_dir_all(v2_src.join("MyMod")).unwrap();
        std::fs::create_dir_all(&mods).unwrap();
        std::fs::write(v1_src.join("mymod.dll"), b"v1").unwrap();
        std::fs::write(v1_src.join("mymod.ini"), b"opt=default\r\n").unwrap();
        std::fs::write(v1_src.join("MyMod").join("data.tsv"), b"d1").unwrap();
        std::fs::write(v1_src.join("MyMod").join("old.txt"), b"obsolete").unwrap();

        std::fs::write(v2_src.join("mymod.dll"), b"v2").unwrap();
        std::fs::write(v2_src.join("mymod.ini"), b"opt=new_default\r\n").unwrap();
        std::fs::write(v2_src.join("MyMod").join("data.tsv"), b"d2").unwrap();

        let system = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
        let tar = system.join("System32").join("tar.exe");
        let zip1 = dir.join("MyMod-0.1.0.zip");
        let zip2 = dir.join("MyMod-0.2.0.zip");
        assert!(std::process::Command::new(&tar).args(["-a", "-cf"]).arg(&zip1).arg("-C").arg(&v1_src).args(["mymod.dll", "mymod.ini", "MyMod"]).status().unwrap().success());
        assert!(std::process::Command::new(&tar).args(["-a", "-cf"]).arg(&zip2).arg("-C").arg(&v2_src).args(["mymod.dll", "mymod.ini", "MyMod"]).status().unwrap().success());

        let preview = inspect_local(&home, &mods, &zip1, None).unwrap();
        assert_eq!(preview.id, "mymod");
        assert_eq!(preview.name, "MyMod");
        assert_eq!(preview.version, "v0.1.0");
        assert!(!preview.updating_existing);
        assert!(!preview.needs_vise);
        assert_eq!(preview.file_count, 4);

        let pkg = mods.join("packages").join("mymod");
        let progress = Progress::default();
        let inst1 = install_local(&home, &mods, &zip1, None, &progress).unwrap();
        assert_eq!(inst1.record.tag, "v0.1.0");
        assert!(inst1.record.is_local());
        assert_eq!(inst1.record.display_name(), "MyMod");
        assert!(pkg.join("mymod.dll").is_file(), "new mod isolated in mods/packages/mymod");
        assert!(!mods.join("mymod.dll").exists(), "not dumped loosely at top of mods/");
        assert!(pkg.join("MyMod").join("old.txt").is_file());

        // User edits ini and disables the dll (.off)
        std::fs::write(pkg.join("mymod.ini"), b"opt=user_choice\r\n").unwrap();
        std::fs::rename(pkg.join("mymod.dll"), pkg.join("mymod.dll.off")).unwrap();

        let preview2 = inspect_local(&home, &mods, &zip2, Some(&preview.id)).unwrap();
        assert!(preview2.updating_existing);
        assert_eq!(preview2.version, "v0.2.0");

        let inst2 = install_local(&home, &mods, &zip2, Some(&preview.id), &progress).unwrap();
        assert_eq!(inst2.record.tag, "v0.2.0");
        assert_eq!(std::fs::read_to_string(pkg.join("mymod.ini")).unwrap(), "opt=user_choice\r\n", "user ini kept");
        assert!(!pkg.join("mymod.dll").exists() && pkg.join("mymod.dll.off").is_file(), ".off stayed off");
        assert_eq!(std::fs::read(pkg.join("mymod.dll.off")).unwrap(), b"v2", "code updated");
        assert!(!pkg.join("MyMod").join("old.txt").exists(), "obsolete file removed");
        assert_eq!(std::fs::read_dir(mods.join("packages")).unwrap().count(), 1, "single folder reused across updates");

        remove(&home, &mods, "mymod").unwrap();
        assert!(!pkg.exists());
        assert!(!mods.join("packages").exists());
        assert!(installed(&home).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan_local_places_vise_luau_scripts_and_assets_under_vise_scripts() {
        let members = vec![
            Member { name: "helpme.luau".into(), size: 1000 },
            Member { name: "helpme/".into(), size: 0 },
            Member { name: "helpme/answer.opus".into(), size: 500 },
            Member { name: "helpme/icon911.png".into(), size: 200 },
            Member { name: "README.md".into(), size: 50 },
        ];
        let p = plan_local(&members).unwrap();
        let dests: Vec<&str> = p.iter().map(|(_, r)| r.as_str()).collect();
        assert_eq!(dests, ["vise/scripts/helpme.luau", "vise/scripts/helpme/answer.opus", "vise/scripts/helpme/icon911.png"]);
    }

    #[test]
    #[ignore]
    fn smoke_import_real_homestead_zip_in_temp() {
        let zip = Path::new(r"e:\Downloads\HYDRA DOWNLOADER\Compressed\Homestead-0.5.3.zip");
        assert!(zip.is_file(), "sample zip missing: {}", zip.display());
        let dir = std::env::temp_dir().join(format!("clancy-homestead-smoke-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (home, mods) = (dir.join("home"), dir.join("mods"));
        std::fs::create_dir_all(&mods).unwrap();
        let preview = inspect_local(&home, &mods, zip, None).unwrap();
        assert_eq!(preview.id, "homestead");
        assert_eq!(preview.name, "Homestead");
        assert_eq!(preview.version, "v0.5.3");
        assert_eq!(preview.file_count, 3465);
        let inst = install_local(&home, &mods, zip, None, &Progress::default()).unwrap();
        assert_eq!(inst.record.files.len(), 3465);
        let pkg = mods.join("packages").join("homestead");
        assert!(pkg.join("homestead.dll").is_file());
        assert!(pkg.join("Homestead").join("MANIFEST.txt").is_file());
        // Simulate re-import with an existing user ini inside Homestead/
        std::fs::write(pkg.join("Homestead").join("user-test.ini"), b"keep=1\r\n").unwrap();
        let _inst2 = install_local(&home, &mods, zip, Some("homestead"), &Progress::default()).unwrap();
        assert_eq!(std::fs::read_to_string(pkg.join("Homestead").join("user-test.ini")).unwrap(), "keep=1\r\n");
        remove(&home, &mods, "homestead").unwrap();
        assert!(!pkg.exists());
        assert!(installed(&home).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_repo_input_supports_github_and_forgejo_hosts() {
        assert_eq!(parse_repo_input("Alexr03/x3GPS").as_deref(), Some("Alexr03/x3GPS"));
        assert_eq!(parse_repo_input("https://github.com/Alexr03/x3GPS/releases").as_deref(), Some("Alexr03/x3GPS"));
        assert_eq!(parse_repo_input("https://github.com/Alexr03/x3GPS.git").as_deref(), Some("Alexr03/x3GPS"));
        assert_eq!(parse_repo_input("https://git.gtahub.st/seven/homestead").as_deref(), Some("https://git.gtahub.st/seven/homestead"));
        assert_eq!(parse_repo_input("git.gtahub.st/seven/homestead.git").as_deref(), Some("https://git.gtahub.st/seven/homestead"));
        assert_eq!(parse_repo_input("https://git.gtahub.st/seven/homestead/releases/tag/v0.6.1").as_deref(), Some("https://git.gtahub.st/seven/homestead"));
        assert_eq!(repo_page_url("Alexr03/x3GPS").as_deref(), Some("https://github.com/Alexr03/x3GPS"));
        assert_eq!(repo_page_url("https://git.gtahub.st/seven/homestead").as_deref(), Some("https://git.gtahub.st/seven/homestead"));
        assert_eq!(release_url("https://git.gtahub.st/seven/homestead", None), "https://git.gtahub.st/api/v1/repos/seven/homestead/releases/latest");
        assert_eq!(release_url("Alexr03/x3GPS", None), "https://api.github.com/repos/Alexr03/x3GPS/releases/latest");
        for bad in ["http://git.gtahub.st/seven/homestead", "https://localhost/a/b", "https://127.0.0.1/a/b", "../bad/repo", "onlyone", "https://user@github.com/a/b"] {
            assert_eq!(parse_repo_input(bad), None, "{bad}");
        }
    }

    #[test]
    fn forgejo_release_parsing_and_asset_picking_prefers_plain_zip() {
        let json = r#"{
            "tag_name": "v0.6.1",
            "assets": [
                {"name": "Homestead-0.6.1-pengvin.zip", "size": 77967256, "browser_download_url": "https://git.gtahub.st/seven/homestead/releases/download/v0.6.1/Homestead-0.6.1-pengvin.zip"},
                {"name": "Homestead-0.6.1.zip", "size": 79050825, "browser_download_url": "https://git.gtahub.st/seven/homestead/releases/download/v0.6.1/Homestead-0.6.1.zip"},
                {"name": "SHA256SUMS.txt", "size": 180, "browser_download_url": "https://git.gtahub.st/seven/homestead/releases/download/v0.6.1/SHA256SUMS.txt"},
                {"name": "Evil.zip", "size": 100, "browser_download_url": "https://evil.example/Evil.zip"}
            ]
        }"#;
        let rel = read_release(json, "https://git.gtahub.st/seven/homestead").unwrap();
        assert_eq!(rel.tag, "v0.6.1");
        assert_eq!(rel.assets.len(), 3, "external host dropped");
        assert_eq!(pick_asset(&rel, None).map(|a| a.name.as_str()), Some("Homestead-0.6.1.zip"));
        assert_eq!(sums_asset(&rel).map(|a| a.name.as_str()), Some("SHA256SUMS.txt"));
    }

    #[test]
    fn match_catalog_entry_links_curated_dll_and_slug() {
        let cat = [
            Entry { id: "gta-vi-achievements".into(), name: "Achievements".into(), repo: "Sumo1433/SumoNoir-Achievements".into(), ..Entry::default() },
            Entry { id: "x3gps".into(), name: "x3GPS".into(), repo: "Alexr03/x3GPS".into(), ..Entry::default() },
        ];
        let mk = |id: &str, dll: &str| LocalPreview {
            source: PathBuf::from("test.zip"),
            id: id.into(),
            name: id.into(),
            version: "v1.0.0".into(),
            entries: vec![dll.into()],
            folders: Vec::new(),
            file_count: 1,
            total_bytes: 1,
            skipped_count: 0,
            updating_existing: false,
            existing_untracked: Vec::new(),
            needs_vise: false,
        };
        assert_eq!(match_catalog_entry(&mk("achievements", "Achievements.dll"), &cat).map(|e| e.id.as_str()), Some("gta-vi-achievements"));
        assert_eq!(match_catalog_entry(&mk("x3gps", "x3GPS.dll"), &cat).map(|e| e.id.as_str()), Some("x3gps"));
        assert_eq!(match_catalog_entry(&mk("homestead", "homestead.dll"), &cat), None);
    }

    #[test]
    fn set_record_repo_adopts_untracked_top_file_only_without_touching_companion_saves() {
        let dir = std::env::temp_dir().join(format!("clancy-link-repo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (home, mods) = (dir.join("home"), dir.join("mods"));
        std::fs::create_dir_all(mods.join("Homestead")).unwrap();
        std::fs::write(mods.join("homestead.dll"), b"dll").unwrap();
        std::fs::write(mods.join("Homestead").join("homestead-ledger.tsv"), b"save").unwrap();
        let rec = set_record_repo(&home, &mods, "homestead", "Homestead", "v0.5.3", Some("homestead.dll"), "https://git.gtahub.st/seven/homestead").unwrap();
        assert_eq!(rec.repo, "https://git.gtahub.st/seven/homestead");
        assert_eq!(rec.files.len(), 1);
        assert_eq!(rec.files[0].0, "homestead.dll");
        assert!(mods.join("Homestead").join("homestead-ledger.tsv").is_file());
        // Unlink clears repo and keeps record intact.
        let rec2 = set_record_repo(&home, &mods, "homestead", "Homestead", "v0.5.3", Some("homestead.dll"), "").unwrap();
        assert!(rec2.is_local());
        assert_eq!(rec2.display_name(), "Homestead");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore]
    fn live_check_gtahub_homestead_latest_tag() {
        let tag = latest_release_tag("https://git.gtahub.st/seven/homestead").expect("tag from git.gtahub.st");
        assert!(tag.starts_with('v'), "unexpected tag: {tag}");
        eprintln!("git.gtahub.st/seven/homestead latest = {tag}");
    }

    #[test]
    #[ignore]
    fn live_inspect_gtahub_homestead_url() {
        let p = inspect_repo_url("https://git.gtahub.st/seven/homestead", &[]).expect("inspect gtahub");
        assert_eq!(p.id, "homestead");
        assert_eq!(p.name, "Homestead");
        assert_eq!(p.repo, "https://git.gtahub.st/seven/homestead");
        assert!(p.tag.starts_with('v'));
        assert!(p.asset_name.ends_with(".zip") && !p.asset_name.contains("pengvin"));
        assert!(!p.catalog_match);
        eprintln!("inspect_repo_url = {p:?}");
    }

    #[test]
    #[ignore]
    fn live_inspect_and_install_helpme_in_temp() {
        let p = inspect_repo_url("https://github.com/keiranross/HelpMe", &[]).expect("inspect HelpMe");
        assert_eq!(p.id, "helpme");
        assert!(p.tag.starts_with('v'));
        let dir = std::env::temp_dir().join(format!("clancy-helpme-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (home, mods) = (dir.join("home"), dir.join("mods"));
        std::fs::create_dir_all(&mods).unwrap();
        let entry = Entry { id: p.id.clone(), name: p.name.clone(), repo: p.repo.clone(), tag: p.tag.clone(), ..Entry::default() };
        let done = install_all_with(&home, &mods, &[(entry, true, true)], &Progress::default()).expect("install HelpMe");
        assert!(mods.join("vise").join("scripts").join("helpme.luau").is_file());
        assert!(mods.join("vise").join("scripts").join("helpme").join("answer.opus").is_file());
        assert_eq!(done[0].record.files.len(), 12);
        remove(&home, &mods, "helpme").unwrap();
        assert!(!mods.join("vise").join("scripts").join("helpme.luau").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn organize_installed_moves_flat_mods_and_companion_saves_into_packages() {
        let dir = std::env::temp_dir().join(format!("clancy-organize-mods-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (home, mods) = (dir.join("home"), dir.join("mods"));
        std::fs::create_dir_all(records_dir(&home)).unwrap();
        std::fs::create_dir_all(mods.join("Homestead")).unwrap();
        std::fs::create_dir_all(mods.join("vise")).unwrap();

        // Managed flat mod with companion folder + untracked saves.
        std::fs::write(mods.join("homestead.dll"), b"hs-dll").unwrap();
        std::fs::write(mods.join("Homestead").join("data.bin"), b"hs-data").unwrap();
        std::fs::write(mods.join("Homestead").join("homestead-ledger.tsv"), b"save-ledger").unwrap();
        std::fs::write(mods.join("Homestead").join("profile.txt"), b"save-profile").unwrap();
        let hs = Record {
            id: "homestead".into(),
            name: "Homestead".into(),
            repo: "https://git.gtahub.st/seven/homestead".into(),
            tag: "v0.6.1".into(),
            files: vec![("homestead.dll".into(), "aaa".into()), ("Homestead/data.bin".into(), "bbb".into())],
            ..Record::default()
        };
        std::fs::write(record_path(&home, "homestead").unwrap(), hs.text()).unwrap();

        // Managed disabled mod with sibling log file.
        std::fs::write(mods.join("VicePatch.dll.off"), b"vp-dll").unwrap();
        std::fs::write(mods.join("VicePatch.log"), b"vp-log").unwrap();
        let vp = Record {
            id: "vice-patch".into(),
            name: "VicePatch".into(),
            repo: "example/vicepatch".into(),
            tag: "v1.4.0".into(),
            files: vec![("VicePatch.dll".into(), "ccc".into())],
            ..Record::default()
        };
        std::fs::write(record_path(&home, "vice-patch").unwrap(), vp.text()).unwrap();

        // Managed VISE mod: must stay under mods/vise/.
        std::fs::write(mods.join("vise").join("vise_core.dll"), b"vise").unwrap();
        let vise = Record {
            id: "vise".into(),
            name: "VISE".into(),
            repo: "letilav0/VISE".into(),
            tag: "v1".into(),
            files: vec![("vise/vise_core.dll".into(), "ddd".into())],
            ..Record::default()
        };
        std::fs::write(record_path(&home, "vise").unwrap(), vise.text()).unwrap();

        // Untracked multi-ASI pack sharing one INI: must remain untouched!
        std::fs::write(mods.join("rgvi-jammer.asi"), b"j").unwrap();
        std::fs::write(mods.join("rgvi-perf.asi"), b"p").unwrap();
        std::fs::write(mods.join("real-garages-vi.ini"), b"cfg").unwrap();

        assert_eq!(loose_managed_mods(&home).len(), 2);
        let done = organize_installed(&home, &mods).unwrap();
        assert_eq!(done.len(), 2);

        // Homestead + companion saves moved cleanly.
        assert!(mods.join("packages").join("homestead").join("homestead.dll").is_file());
        assert!(mods.join("packages").join("homestead").join("Homestead").join("data.bin").is_file());
        assert!(mods.join("packages").join("homestead").join("Homestead").join("homestead-ledger.tsv").is_file());
        assert!(mods.join("packages").join("homestead").join("Homestead").join("profile.txt").is_file());
        assert!(!mods.join("homestead.dll").exists());
        assert!(!mods.join("Homestead").exists());

        // Disabled VicePatch.dll.off + VicePatch.log moved cleanly.
        assert!(mods.join("packages").join("vice-patch").join("VicePatch.dll.off").is_file());
        assert!(mods.join("packages").join("vice-patch").join("VicePatch.log").is_file());
        assert!(!mods.join("VicePatch.dll.off").exists());
        assert!(!mods.join("VicePatch.log").exists());

        // VISE and untracked rgvi-* stayed untouched.
        assert!(mods.join("vise").join("vise_core.dll").is_file());
        assert!(mods.join("rgvi-jammer.asi").is_file());
        assert!(mods.join("rgvi-perf.asi").is_file());
        assert!(mods.join("real-garages-vi.ini").is_file());

        // Records updated and no loose managed mods remain.
        let hs_after = Record::parse(&std::fs::read_to_string(record_path(&home, "homestead").unwrap()).unwrap()).unwrap();
        assert_eq!(hs_after.files[0].0, "packages/homestead/homestead.dll");
        assert_eq!(hs_after.files[1].0, "packages/homestead/Homestead/data.bin");
        let vp_after = Record::parse(&std::fs::read_to_string(record_path(&home, "vice-patch").unwrap()).unwrap()).unwrap();
        assert_eq!(vp_after.files[0].0, "packages/vice-patch/VicePatch.dll");
        assert!(loose_managed_mods(&home).is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pick_asset_prefers_windows_zip_over_shorter_linux_zip() {
        let mk = |name: &str| Asset { name: name.into(), url: String::new(), size: 1, sha256: None };
        let marina = Release {
            tag: "v2.1.0".into(),
            assets: vec![mk("BriansMarina-2.1.0-linux-x86_64.zip"), mk("Brians-Boatworks-and-Marina-v2.1.0.zip")],
        };
        assert_eq!(pick_asset(&marina, None).map(|a| a.name.as_str()), Some("Brians-Boatworks-and-Marina-v2.1.0.zip"));

        let hs = Release {
            tag: "v0.6.1".into(),
            assets: vec![mk("Homestead-0.6.1-pengvin.zip"), mk("Homestead-0.6.1.zip")],
        };
        assert_eq!(pick_asset(&hs, None).map(|a| a.name.as_str()), Some("Homestead-0.6.1.zip"));

        let clancy = Release {
            tag: "v1.0".into(),
            assets: vec![mk("Mod.zip"), mk("Mod-clancy.zip")],
        };
        assert_eq!(pick_asset(&clancy, None).map(|a| a.name.as_str()), Some("Mod-clancy.zip"));
    }

    #[test]
    fn failed_local_inspect_writes_privacy_safe_mod_install_log() {
        let dir = std::env::temp_dir().join(format!("clancy-mod-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (home, mods, src_dir) = (dir.join("home"), dir.join("mods"), dir.join("secret-user-dir"));
        std::fs::create_dir_all(&mods).unwrap();
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::write(src_dir.join("only_linux.so"), b"elf").unwrap();
        let zip = src_dir.join("linux-only.zip");
        let status = std::process::Command::new("tar.exe")
            .args(["-a", "-cf"])
            .arg(&zip)
            .args(["-C"])
            .arg(&src_dir)
            .arg("only_linux.so")
            .status()
            .unwrap();
        assert!(status.success());

        let err = inspect_local(&home, &mods, &zip, None).unwrap_err().to_string();
        assert!(err.contains("Linux/macOS"), "unexpected err: {err}");

        let log_path = install_log_path(&home);
        assert!(log_path.is_file());
        let text = std::fs::read_to_string(&log_path).unwrap();
        assert!(text.contains("source: linux-only.zip"), "{text}");
        assert!(text.contains("only_linux.so"), "{text}");
        assert!(text.contains("Linux/macOS"), "{text}");
        assert!(!text.contains("secret-user-dir"), "full local path leaked: {text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore]
    fn live_inspect_and_install_brians_marina_in_temp() {
        let p = inspect_repo_url("https://github.com/sjackp/brians-boatworks-marina", &[]).expect("inspect marina");
        assert_eq!(p.asset_name, "Brians-Boatworks-and-Marina-v2.1.0.zip");
        let dir = std::env::temp_dir().join(format!("clancy-marina-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (home, mods) = (dir.join("home"), dir.join("mods"));
        std::fs::create_dir_all(&mods).unwrap();
        let entry = Entry { id: p.id.clone(), name: p.name.clone(), repo: p.repo.clone(), tag: p.tag.clone(), ..Entry::default() };
        install_all_with(&home, &mods, &[(entry, true, true)], &Progress::default()).expect("install marina");
        let pkg = mods.join("packages").join("brians-boatworks-marina");
        assert!(pkg.join("BriansMarina.dll").is_file());
        assert!(pkg.join("BriansMarina.ini").is_file());
        assert!(pkg.join("BriansMarina").join("nmvi_app_personal_vessel.png").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
