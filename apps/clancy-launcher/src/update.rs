//! Updates: the latest release by the release page's redirect (GitHub's API only when there is
//! none: it answers 60 requests an hour per address), and the update installed over this folder.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::paths::{LAUNCHER_EXE, RELEASE_API, RELEASE_DOWNLOAD, RELEASE_LATEST, RELEASES_API, REPO_URL, Root};
use crate::services::robocopy;

/// A release's version as numbers (`v1.5.6` or `1.5.6`).
pub fn version_of(text: &str) -> Option<(u32, u32, u32)> {
    let t = text.trim().trim_start_matches('v');
    let mut p = t.split('.');
    let a = p.next()?.parse().ok()?;
    let b = p.next()?.parse().ok()?;
    let c = p.next()?.parse().ok()?;
    p.next().is_none().then_some((a, b, c))
}

/// A version's place in order: its numbers, then a release (`u32::MAX`) after its test builds
/// (`-test.N`: N). `v1.7.0` and `1.7.0-test.2`; anything else is `None`.
pub fn order_of(text: &str) -> Option<(u32, u32, u32, u32)> {
    let t = text.trim().trim_start_matches('v');
    let (base, suffix) = match t.split_once('-') {
        Some((b, s)) => (b, Some(s)),
        None => (t, None),
    };
    let (a, b, c) = version_of(base)?;
    // A date-like tag (v2026.12.06, the first release's) is no version: read as one, it
    // passed every 1.x and the test channel offered it (#316).
    if a >= 100 {
        return None;
    }
    let n = match suffix {
        None => u32::MAX,
        Some(s) => s.strip_prefix("test.")?.parse().ok()?,
    };
    Some((a, b, c, n))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: (u32, u32, u32),
    pub tag: String,
    /// [`order_of`] the tag.
    pub order: (u32, u32, u32, u32),
}

impl Release {
    /// The version as its tag names it, with a test build's suffix (`1.7.0-test.1`).
    pub fn version_text(&self) -> String {
        self.tag.trim_start_matches('v').to_owned()
    }
    /// A test build (from the test channel).
    pub fn is_test(&self) -> bool {
        self.order.3 != u32::MAX
    }
    pub fn name(&self) -> String {
        format!("Clancy-N-{}.zip", self.version_text())
    }
    /// The release's page on GitHub, with its notes.
    pub fn notes_url(&self) -> String {
        format!("{REPO_URL}/releases/tag/{}", self.tag)
    }
    pub fn zip_url(&self) -> String {
        format!("{RELEASE_DOWNLOAD}/{}/{}", self.tag, self.name())
    }
}

pub fn release_of_tag(tag: &str) -> Option<Release> {
    let order = order_of(tag)?;
    Some(Release { version: (order.0, order.1, order.2), tag: tag.trim().to_owned(), order })
}

/// The newest release or test build (`-test.N`, published as pre-releases) of the last 30, by
/// [`order_of`]: the test channel's (`update_channel = test`).
pub fn latest_with_tests() -> anyhow::Result<Option<Release>> {
    let json = clancy_net::text(RELEASES_API)?;
    Ok(tags_in_json(&json).iter().filter_map(|t| release_of_tag(t)).max_by_key(|r| r.order))
}

/// Every `tag_name` of a JSON list of releases.
fn tags_in_json(json: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = json;
    while let Some(at) = rest.find("\"tag_name\"") {
        rest = &rest[at..];
        if let Some(t) = tag_in_json(rest) {
            out.push(t);
        }
        rest = &rest["\"tag_name\"".len()..];
    }
    out
}

/// The latest release (`Ok(None)`: none the launcher can read).
pub fn latest() -> anyhow::Result<Option<Release>> {
    match clancy_net::location(RELEASE_LATEST) {
        Ok(to) => {
            let tag = to.trim_end_matches('/').rsplit('/').next().unwrap_or_default().to_owned();
            if let Some(r) = release_of_tag(&tag) {
                return Ok(Some(r));
            }
        }
        Err(e) => {
            // No redirect (GitHub changed the page?): the API, once.
            let json = clancy_net::text(RELEASE_API).map_err(|_| e)?;
            return Ok(tag_in_json(&json).and_then(|t| release_of_tag(&t)));
        }
    }
    let json = clancy_net::text(RELEASE_API)?;
    Ok(tag_in_json(&json).and_then(|t| release_of_tag(&t)))
}

/// The `tag_name` of a release's JSON.
fn tag_in_json(json: &str) -> Option<String> {
    let at = json.find("\"tag_name\"")? + "\"tag_name\"".len();
    let rest = json[at..].trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
    Some(rest[..rest.find('"')?].to_owned())
}

/// A release of the list Support's "Other versions" shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub release: Release,
    /// The day it was published (`2026-12-18`), from `published_at`; empty when the list has none.
    pub date: String,
    /// The zip's size in bytes, where the list names it.
    pub size: Option<u64>,
}

/// How long the list of releases is kept before GitHub is asked again (its API answers 60
/// requests an hour per address).
pub const LIST_FRESH: Duration = Duration::from_secs(10 * 60);

/// Whether a list read at `read` is still good at `now`.
pub fn list_fresh(read: std::time::Instant, now: std::time::Instant) -> bool {
    now.saturating_duration_since(read) < LIST_FRESH
}

/// The last 30 releases and test builds, newest first ([`releases_in_json`]).
pub fn releases() -> anyhow::Result<Vec<Listed>> {
    Ok(releases_in_json(&clancy_net::text(RELEASES_API)?))
}

/// The releases of a JSON list of them that the launcher can read ([`release_of_tag`]; drafts
/// left out), each once, newest first, with its day and its zip's size.
pub fn releases_in_json(json: &str) -> Vec<Listed> {
    let starts: Vec<usize> = json.match_indices("\"tag_name\"").map(|(i, _)| i).collect();
    let mut out: Vec<Listed> = Vec::new();
    for (n, &at) in starts.iter().enumerate() {
        // A release's fields after its tag, up to the next release's tag.
        let part = &json[at..starts.get(n + 1).copied().unwrap_or(json.len())];
        let Some(release) = value_in_json(part, "tag_name").and_then(release_of_tag) else { continue };
        if value_in_json(part, "draft") == Some("true") || out.iter().any(|l| l.release.tag == release.tag) {
            continue;
        }
        let date = value_in_json(part, "published_at")
            .and_then(|d| d.get(..10))
            .filter(|d| d.bytes().enumerate().all(|(i, b)| if i == 4 || i == 7 { b == b'-' } else { b.is_ascii_digit() }))
            .unwrap_or_default()
            .to_owned();
        // The zip among its assets: the first `"size"` after its name.
        let zip = release.name();
        let size = part
            .match_indices("\"name\"")
            .find(|(i, _)| value_in_json(&part[*i..], "name") == Some(zip.as_str()))
            .and_then(|(i, _)| value_in_json(&part[i..], "size"))
            .and_then(|s| s.parse().ok());
        out.push(Listed { release, date, size });
    }
    out.sort_by_key(|l| std::cmp::Reverse(l.release.order));
    out
}

/// The value of the first `"key":` in `json`: a string's characters (as written, escapes and
/// all) or a bare word (`true`, `12`, `null`).
fn value_in_json<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let name = format!("\"{key}\"");
    let at = json.find(&name)? + name.len();
    let rest = json[at..].trim_start().strip_prefix(':')?.trim_start();
    if let Some(s) = rest.strip_prefix('"') {
        let mut escaped = false;
        for (i, c) in s.char_indices() {
            match c {
                '\\' if !escaped => escaped = true,
                '"' if !escaped => return Some(&s[..i]),
                _ => escaped = false,
            }
        }
        None
    } else {
        let end = rest.find(|c: char| c == ',' || c == '}' || c == ']' || c.is_whitespace()).unwrap_or(rest.len());
        Some(&rest[..end])
    }
}

/// What a version of the list offers, against the one installed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// Newer: the update, over the folder.
    Update,
    /// Older: a clean install of it ([`crate::clean`]).
    Back,
    /// The one installed: a clean install of it again.
    Reinstall,
}

/// What `release` offers when `installed` is the version here (unreadable: every one is an update).
pub fn act_of(installed: &str, release: &Release) -> Act {
    match order_of(installed) {
        Some(mine) if release.order == mine => Act::Reinstall,
        Some(mine) if release.order < mine => Act::Back,
        _ => Act::Update,
    }
}

/// The versions shown, newest first, each with what it offers: test builds only with the test
/// channel on (`tests`), except the one installed.
pub fn shown(list: &[Listed], installed: &str, tests: bool) -> Vec<(Listed, Act)> {
    list.iter()
        .map(|l| (l.clone(), act_of(installed, &l.release)))
        .filter(|(l, act)| tests || !l.release.is_test() || *act == Act::Reinstall)
        .collect()
}

/// What the installation is doing, for the window.
pub type Progress = std::sync::Arc<std::sync::Mutex<String>>;

/// Where a release's zip comes from and how it is opened: GitHub and `tar` for the window
/// ([`GitHub`]); a test gives a zip of its own, with no network.
pub trait Source {
    /// The release's zip, downloaded to `to`.
    fn download(&self, release: &Release, to: &Path, say: &dyn Fn(String)) -> anyhow::Result<()>;
    /// The SHA-256 published beside the zip (the text of its `.sha256` file).
    fn sha256(&self, release: &Release) -> anyhow::Result<String>;
    /// The zip's files into `to`.
    fn unpack(&self, zip: &Path, to: &Path) -> anyhow::Result<()>;
}

/// The project's GitHub Releases.
pub struct GitHub;

impl Source for GitHub {
    fn download(&self, release: &Release, to: &Path, say: &dyn Fn(String)) -> anyhow::Result<()> {
        clancy_net::download(&release.zip_url(), to, |done, total| {
            say(match total {
                Some(t) if t > 0 => format!("{} / {} MB", done >> 20, t >> 20),
                _ => format!("{} MB", done >> 20),
            });
        })
    }
    fn sha256(&self, release: &Release) -> anyhow::Result<String> {
        clancy_net::text(&format!("{}.sha256", release.zip_url()))
    }
    fn unpack(&self, zip: &Path, to: &Path) -> anyhow::Result<()> {
        clancy_net::unzip(zip, to, &[])
    }
}

/// The release's zip downloaded into `work`, checked against its published SHA-256 and
/// unpacked; the folder of its files (`work\x`), whose `VERSION` and `bin\clancy.exe` are
/// checked. Nothing outside `work` is touched.
pub fn fetch(source: &dyn Source, release: &Release, work: &Path, say: &dyn Fn(String)) -> anyhow::Result<PathBuf> {
    use anyhow::bail;
    let zip = work.join(release.name());
    source.download(release, &zip, say)?;
    let sum = source.sha256(release)?;
    let want = sum.split_whitespace().next().unwrap_or_default().to_ascii_uppercase();
    let got = clancy_net::sha256_file(&zip)?;
    if want.len() != 64 || !want.bytes().all(|b| b.is_ascii_hexdigit()) || got != want {
        bail!("SHA-256 {got}, expected {want}");
    }
    say("unzip".into());
    let x = work.join("x");
    source.unpack(&zip, &x)?;
    let version = std::fs::read_to_string(x.join("VERSION")).ok().and_then(|t| t.lines().next().map(|l| l.trim().to_owned()));
    if !x.join("bin").join("clancy.exe").is_file() || version.is_none() {
        bail!("the zip is not a Clancy release folder");
    }
    if version.as_deref() != Some(release.version_text().as_str()) {
        bail!("the zip's VERSION is not the release's");
    }
    Ok(x)
}

/// The download's folder of an update: of this process (two launchers do not share it).
pub fn work_dir(release: &Release) -> PathBuf {
    std::env::temp_dir().join(format!("clancy-update-{}-{}", release.version_text(), std::process::id()))
}

/// Downloads, checks and installs `release` over the launcher's folder; `Ok(())` when done. The
/// running launcher is renamed (`Clancy Launcher.exe.old`, deleted at the next start) so that
/// the release's can take its place. The folder's lock is held throughout (a clean install of it
/// waits); `control`: cancelled before the copy (nothing of the folder touched), told when the
/// copy begins.
pub fn install(root: &Root, release: &Release, progress: &Progress, control: &crate::clean::Control) -> anyhow::Result<()> {
    use anyhow::{Context, bail};
    // This folder's game only: another folder's runs from its own files.
    if root.layer.as_ref().is_some_and(|l| !crate::paths::game_processes_of(&l.exe).is_empty()) {
        bail!("{}", "close the game first");
    }
    let _lock = crate::clean::Lock::take(&root.dir).map_err(|_| anyhow::anyhow!("a clean install or an update of this folder is under way"))?;
    let say = |s: String| {
        if let Ok(mut p) = progress.lock() {
            *p = s;
        }
    };
    let work = work_dir(release);
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work)?;
    let result = (|| -> anyhow::Result<()> {
        let x = fetch(&GitHub, release, &work, &say)?;
        if control.cancelled() {
            bail!("cancelled");
        }
        control.swapping.store(true, std::sync::atomic::Ordering::SeqCst);
        say("backup".into());
        backup_current(root).context("backing up current version")?;
        say("copy".into());
        // The replacement shaders as the release has them (a shader dropped there must go).
        let code = robocopy(&x.join("bin").join("shader-replace"), &root.dir.join("bin").join("shader-replace"), &["/MIR"]);
        if code >= 8 {
            bail!("robocopy {code} (shader-replace)");
        }
        // This launcher out of the way of the release's (a running executable can be renamed,
        // not written over).
        let me = std::env::current_exe().context("the launcher's own path")?;
        let target = root.dir.join(LAUNCHER_EXE);
        if x.join(LAUNCHER_EXE).is_file() && same_file(&me, &target) {
            let old = old_path(&target);
            let _ = std::fs::remove_file(&old);
            std::fs::rename(&target, &old).context("renaming the running launcher")?;
        }
        // The rest copied over, adding and replacing only: data, cache, logs, launcher.ini and the
        // downloaded DLLs are not in the zip and stay.
        let shaders = x.join("bin").join("shader-replace");
        let code = robocopy(&x, &root.dir, &["/E", "/XD", &shaders.display().to_string()]);
        if code >= 8 {
            bail!("robocopy {code}");
        }
        // What this release put here, for a clean install later (going back moves exactly these).
        crate::clean::note_files(&root.dir, &x, true);
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&work);
    result
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

pub fn old_path(exe: &Path) -> PathBuf {
    let mut s = exe.as_os_str().to_owned();
    s.push(".old");
    PathBuf::from(s)
}

/// At the start: what an update left (the previous launcher renamed) and what the PowerShell
/// launcher's folders kept after updates (they only add files), which antivirus programs flag.
pub fn tidy(root: &Root) {
    let me = root.dir.join(LAUNCHER_EXE);
    let _ = std::fs::remove_file(old_path(&me));
    if root.packaged && me.is_file() {
        for leftover in ["launcher.ps1", "install-deps.ps1", "install-deps.cmd"] {
            let _ = std::fs::remove_file(root.dir.join(leftover));
        }
    }
}

/// How long a launcher left open waits to look for a newer version again.
pub const RECHECK_EVERY: Duration = Duration::from_secs(3 * 60 * 60);

/// A window brought back to the front looks again when the last look is this old. It is also the
/// least there is between two looks: the test channel asks GitHub's API, which answers 60
/// requests an hour per address (a look every 30 minutes is two of them).
pub const RECHECK_ON_FOCUS: Duration = Duration::from_secs(30 * 60);

/// What decides whether the open launcher looks for a newer version now ([`Recheck::due`]). All
/// of it is given, the time too, so that the answer is a function of these and nothing else.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Recheck {
    /// The check is on (`update_check` in `launcher.ini`).
    pub on: bool,
    /// A packaged launcher: a source tree has nothing to update.
    pub packaged: bool,
    /// A download or a look is under way.
    pub busy: bool,
    /// A newer version is known already: it stays on the pages (a look for a still newer one
    /// keeps it shown, and a failed one gives it back), and no look of the launcher's own is made.
    pub known: bool,
    /// This folder's game is running.
    pub game_running: bool,
    /// The window just came back to the front.
    pub focus_gained: bool,
    /// How long ago the last look ended, whether it found, found nothing or failed (a failed
    /// look counts: else an offline PC would ask again at every frame); `None`: no look yet (the
    /// first is the start's).
    pub since: Option<Duration>,
}

impl Recheck {
    /// Whether to look now: every [`RECHECK_EVERY`], and at the window's return to the front once
    /// the last look is [`RECHECK_ON_FOCUS`] old; never while it is off, a download or a look
    /// is under way, a newer version is known or the game runs.
    pub fn due(&self) -> bool {
        if !self.on || !self.packaged || self.busy || self.known || self.game_running {
            return false;
        }
        self.since.is_some_and(|since| since >= RECHECK_EVERY || (self.focus_gained && since >= RECHECK_ON_FOCUS))
    }
}

/// Metadata for a pre-update backup saved under `backups\previous-version`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackupInfo {
    pub version: String,
    pub timestamp: String,
}

pub fn backup_dir(root: &Root) -> PathBuf {
    root.dir.join("backups").join("previous-version")
}

pub fn previous_backup(root: &Root) -> Option<BackupInfo> {
    let dir = backup_dir(root);
    if !dir.join("backup.ini").is_file() || !dir.join("VERSION").is_file() || !dir.join("bin").join("clancy.exe").is_file() {
        return None;
    }
    let text = std::fs::read_to_string(dir.join("backup.ini")).ok()?;
    let mut version = String::new();
    let mut timestamp = String::new();
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        match k.trim() {
            "version" => version = v.trim().to_owned(),
            "timestamp" => timestamp = v.trim().to_owned(),
            _ => {}
        }
    }
    (!version.is_empty()).then_some(BackupInfo { version, timestamp })
}

fn copy_tree(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_tree(&from, &to)?;
        } else if ty.is_file() {
            std::fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

/// Snapshots the currently installed Clancy binaries, config files, and per-title `.ini` files
/// into `backups\previous-version`, excluding game saves and shader caches.
pub fn backup_current(root: &Root) -> anyhow::Result<()> {
    let dir = backup_dir(root);
    let tmp = root.dir.join("backups").join("previous-version.tmp");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp)?;
    let res = (|| -> anyhow::Result<()> {
        for entry in std::fs::read_dir(&root.dir)? {
            let entry = entry?;
            if !entry.file_type()?.is_file() {
                continue;
            }
            let name = entry.file_name();
            if name.to_string_lossy().to_ascii_lowercase().ends_with(".old") {
                continue;
            }
            std::fs::copy(entry.path(), tmp.join(name))?;
        }
        let bin = root.dir.join("bin");
        if bin.is_dir() {
            copy_tree(&bin, &tmp.join("bin"))?;
        }
        if let Some(layer) = &root.layer
            && layer.data.is_dir()
        {
            for title in std::fs::read_dir(&layer.data)?.flatten() {
                if !title.file_type().is_ok_and(|t| t.is_dir()) {
                    continue;
                }
                let title_dst = tmp.join("title-ini").join(title.file_name());
                for item in std::fs::read_dir(title.path())?.flatten() {
                    if !item.file_type().is_ok_and(|t| t.is_file()) {
                        continue;
                    }
                    let name = item.file_name();
                    if name.to_string_lossy().to_ascii_lowercase().ends_with(".ini") {
                        std::fs::create_dir_all(&title_dst)?;
                        std::fs::copy(item.path(), title_dst.join(name))?;
                    }
                }
            }
        }
        let info = format!("version = {}\r\ntimestamp = {}\r\n", root.version, crate::paths::stamp_now());
        std::fs::write(tmp.join("backup.ini"), info)?;
        if dir.exists() {
            std::fs::remove_dir_all(&dir)?;
        }
        std::fs::rename(&tmp, &dir)?;
        Ok(())
    })();
    if res.is_err() {
        let _ = std::fs::remove_dir_all(&tmp);
    }
    res
}

/// Restores the previously backed-up Clancy version and its settings while keeping saves and caches intact.
pub fn restore_previous(root: &Root, progress: &Progress) -> anyhow::Result<String> {
    use anyhow::{Context, bail};
    if root.layer.as_ref().is_some_and(|l| !crate::paths::game_processes_of(&l.exe).is_empty()) {
        bail!("{}", "close the game first");
    }
    let info = previous_backup(root).ok_or_else(|| anyhow::anyhow!("no previous version backup found"))?;
    let backup = backup_dir(root);
    if let Ok(mut p) = progress.lock() {
        *p = "restore".into();
    }
    let me = std::env::current_exe().context("the launcher's own path")?;
    let target = root.dir.join(LAUNCHER_EXE);
    if backup.join(LAUNCHER_EXE).is_file() && same_file(&me, &target) {
        let old = old_path(&target);
        let _ = std::fs::remove_file(&old);
        std::fs::rename(&target, &old).context("renaming the running launcher")?;
    }
    let bin_src = backup.join("bin");
    let bin_dst = root.dir.join("bin");
    if bin_src.is_dir() {
        let code = robocopy(&bin_src, &bin_dst, &["/MIR"]);
        if code >= 8 {
            bail!("robocopy {code} (bin)");
        }
    }
    for entry in std::fs::read_dir(&backup)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry.file_name();
        if name.to_string_lossy().eq_ignore_ascii_case("backup.ini") {
            continue;
        }
        std::fs::copy(entry.path(), root.dir.join(name))?;
    }
    let title_ini = backup.join("title-ini");
    if title_ini.is_dir()
        && let Some(layer) = &root.layer
    {
        for title in std::fs::read_dir(&title_ini)?.flatten() {
            if !title.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let dst = layer.data.join(title.file_name());
            std::fs::create_dir_all(&dst)?;
            for item in std::fs::read_dir(title.path())?.flatten() {
                if item.file_type().is_ok_and(|t| t.is_file()) {
                    std::fs::copy(item.path(), dst.join(item.file_name()))?;
                }
            }
        }
    }
    let _ = std::fs::remove_dir_all(&backup);
    Ok(info.version)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: Duration = Duration::from_secs(60);

    /// A launcher that may look: on, packaged, idle, the last look `minutes` ago.
    fn open(minutes: u32) -> Recheck {
        Recheck { on: true, packaged: true, since: Some(MIN * minutes), ..Recheck::default() }
    }

    /// L3: every three hours on its own, and at the window's return after 30 minutes; never
    /// before, and nothing with no look yet (the start's own comes first).
    #[test]
    fn an_open_launcher_looks_every_three_hours_and_at_the_windows_return() {
        assert!(RECHECK_ON_FOCUS >= 30 * MIN && RECHECK_EVERY >= RECHECK_ON_FOCUS);
        assert!(!open(179).due());
        assert!(open(180).due());
        assert!(open(24 * 60).due());
        // The return to the front: only once the last look is half an hour old.
        let back = |minutes| Recheck { focus_gained: true, ..open(minutes) };
        assert!(!back(0).due());
        assert!(!back(29).due());
        assert!(back(30).due());
        assert!(back(90).due());
        // Without the return, half an hour is nothing.
        assert!(!open(30).due() && !open(150).due());
        // No look yet: nobody asks (the first look is the start's).
        assert!(!Recheck { since: None, focus_gained: true, ..open(0) }.due());
    }

    /// The test channel's GitHub API allows 60 requests an hour: a failed look is a look (it is
    /// stamped as one), so an offline PC does not ask again at each frame or each click on the window.
    #[test]
    fn a_look_that_failed_waits_as_long_as_one_that_found_nothing() {
        // A failure ended a minute ago: not due by the timer, nor by the window's return.
        assert!(!open(1).due());
        assert!(!Recheck { focus_gained: true, ..open(1) }.due());
        // And the shortest wait between two looks is the half hour, whatever came before.
        assert!((0..30).all(|m| !Recheck { focus_gained: true, ..open(m) }.due()));
    }

    /// Nothing starts a look while it is off, in a source tree, with a download or a look under way,
    /// a newer version known, or the game running; and it is due again as soon as that is over.
    #[test]
    fn nothing_looks_while_something_is_in_the_way() {
        let due = || Recheck { focus_gained: true, ..open(4 * 60) };
        assert!(due().due());
        assert!(!Recheck { on: false, ..due() }.due(), "the check is off");
        assert!(!Recheck { packaged: false, ..due() }.due(), "a source tree");
        assert!(!Recheck { busy: true, ..due() }.due(), "a task or a look under way");
        assert!(!Recheck { known: true, ..due() }.due(), "a newer version known");
        assert!(!Recheck { game_running: true, ..due() }.due(), "the game runs");
        assert!(Recheck { game_running: false, busy: false, ..due() }.due());
    }

    /// The list of releases as GitHub's API gives it (cut down): each release's version, its day,
    /// whether it is a test build, and its zip's size, newest first; a draft, a tag the launcher
    /// cannot read, a tag twice and quotes inside the notes do not get in the way.
    #[test]
    fn the_published_versions_are_read_from_the_list() {
        let json = r#"[
          {"url":"https://api.github.com/x/1","author":{"login":"a","id":1},"tag_name":"v1.9.8","draft":false,"prerelease":false,
           "created_at":"2026-12-01T10:00:00Z","published_at":"2026-12-02T11:22:33Z",
           "assets":[{"name":"Clancy-N-1.9.8.zip.sha256","uploader":{"login":"a"},"size":90},
                     {"name": "Clancy-N-1.9.8.zip","label":"","uploader":{"login":"a"},"size": 18874368}],
           "body":"Fixes \"tag_name\": \"v9.9.9\" and a \\\"quote\\\"."},
          {"tag_name":"v1.9.9-test.1","draft":false,"prerelease":true,"published_at":"2026-12-10T08:00:00Z",
           "assets":[{"name":"Clancy-N-1.9.9-test.1.zip","size":19000000}],"body":"x"},
          {"tag_name":"v1.9.9","prerelease":false,"published_at":"2026-12-15T08:00:00Z","assets":[]},
          {"tag_name":"v2.0.0","draft":true,"published_at":null},
          {"tag_name":"v1.7.0-linux.1","published_at":"2026-11-01T00:00:00Z"},
          {"tag_name":"v2026.12.06","published_at":"2026-12-06T00:00:00Z"},
          {"tag_name":"v1.9.8","published_at":"2026-12-03T00:00:00Z"}
        ]"#;
        let list = releases_in_json(json);
        let got: Vec<(String, &str, bool, Option<u64>)> = list.iter().map(|l| (l.release.version_text(), l.date.as_str(), l.release.is_test(), l.size)).collect();
        assert_eq!(
            got,
            [
                ("1.9.9".to_owned(), "2026-12-15", false, None),
                ("1.9.9-test.1".to_owned(), "2026-12-10", true, Some(19_000_000)),
                ("1.9.8".to_owned(), "2026-12-02", false, Some(18_874_368)),
            ]
        );
        // Every tag of the list went through `release_of_tag`.
        assert!(list.iter().all(|l| release_of_tag(&l.release.tag).as_ref() == Some(&l.release)));
        assert!(releases_in_json("").is_empty() && releases_in_json("{\"message\":\"API rate limit exceeded\"}").is_empty());
        assert_eq!(value_in_json(r#"{"a" : "x\"y", "b": true}"#, "a"), Some(r#"x\"y"#));
        assert_eq!(value_in_json(r#"{"a" : "x", "b": true}"#, "b"), Some("true"));
    }

    /// GitHub's API answers 60 requests an hour per address: the list read is kept ten minutes.
    #[test]
    fn the_list_is_kept_ten_minutes() {
        let read = std::time::Instant::now();
        assert_eq!(LIST_FRESH, 10 * MIN);
        assert!(list_fresh(read, read));
        assert!(list_fresh(read, read + 9 * MIN + Duration::from_secs(59)));
        assert!(!list_fresh(read, read + 10 * MIN));
        assert!(!list_fresh(read, read + 60 * MIN));
    }

    /// Each version offers what fits it against the one installed; test builds are shown with the
    /// test channel on, and the one installed whatever the channel.
    #[test]
    fn each_version_offers_what_fits() {
        let listed = |tag: &str| Listed { release: release_of_tag(tag).unwrap(), date: String::new(), size: None };
        let list = [listed("v1.9.10"), listed("v1.9.9-test.2"), listed("v1.9.9-test.1"), listed("v1.9.8"), listed("v1.9.7")];
        let rows = |installed: &str, tests: bool| shown(&list, installed, tests).into_iter().map(|(l, a)| (l.release.version_text(), a)).collect::<Vec<_>>();
        let s = |v: &str, a: Act| (v.to_owned(), a);
        assert_eq!(rows("1.9.8", false), [s("1.9.10", Act::Update), s("1.9.8", Act::Reinstall), s("1.9.7", Act::Back)]);
        assert_eq!(
            rows("1.9.8", true),
            [s("1.9.10", Act::Update), s("1.9.9-test.2", Act::Update), s("1.9.9-test.1", Act::Update), s("1.9.8", Act::Reinstall), s("1.9.7", Act::Back)]
        );
        // A test build installed stays in the list with the channel off; the other is hidden.
        assert_eq!(rows("1.9.9-test.1", false), [s("1.9.10", Act::Update), s("1.9.9-test.1", Act::Reinstall), s("1.9.8", Act::Back), s("1.9.7", Act::Back)]);
        // A version that cannot be read: every one is an update (no clean install offered).
        assert!(rows("0.0.0-dev", false).iter().all(|(_, a)| *a == Act::Update));
    }

    #[test]
    fn versions_and_tags() {
        assert_eq!(order_of("v1.7.0"), Some((1, 7, 0, u32::MAX)));
        assert_eq!(order_of("v1.7.0-test.2"), Some((1, 7, 0, 2)));
        assert!(order_of("v1.7.0-test.2") < order_of("1.7.0"));
        assert!(order_of("v1.7.0-test.1") > order_of("1.6.5"));
        assert_eq!(order_of("v1.7.0-linux.1"), None);
        assert_eq!(order_of("v2026.12.06"), None);
        let r = release_of_tag("v1.7.0-test.1").unwrap();
        assert_eq!((r.version_text().as_str(), r.name().as_str(), r.is_test()), ("1.7.0-test.1", "Clancy-N-1.7.0-test.1.zip", true));
        let json = r#"[{"tag_name": "v1.7.0-test.1","prerelease":true},{"tag_name":"v1.6.5"},{"tag_name":"v1.7.0-linux.1"}]"#;
        assert_eq!(tags_in_json(json), ["v1.7.0-test.1", "v1.6.5", "v1.7.0-linux.1"]);
        assert_eq!(version_of("v1.5.6"), Some((1, 5, 6)));
        assert_eq!(version_of("1.10.0"), Some((1, 10, 0)));
        assert_eq!(version_of("v2026.12.06.1"), None);
        assert!(version_of("v1.5.6").unwrap() > version_of("1.5.5").unwrap());
        let r = release_of_tag("v1.5.6").unwrap();
        assert_eq!(r.zip_url(), "https://github.com/naitangs/clancy-larp/releases/download/v1.5.6/Clancy-N-1.5.6.zip");
        assert_eq!(tag_in_json(r#"{"url":"x","tag_name": "v1.5.6","name":"y"}"#).as_deref(), Some("v1.5.6"));
    }

    #[test]
    fn backup_and_restore_preserves_saves_and_cache_and_recovers_previous_version() {
        let dir = std::env::temp_dir().join(format!("clancy-rollback-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("bin").join("shader-replace")).unwrap();
        std::fs::create_dir_all(dir.join("data").join("7952987A").join("saves")).unwrap();
        std::fs::create_dir_all(dir.join("cache")).unwrap();
        std::fs::write(dir.join("VERSION"), "1.9.4\n").unwrap();
        std::fs::write(dir.join("launcher.ini"), "upscaler = fsr quality\n").unwrap();
        std::fs::write(dir.join("bin").join("clancy.exe"), "old-clancy").unwrap();
        std::fs::write(dir.join("bin").join("shader-replace").join("old.dxil"), "old-shader").unwrap();
        std::fs::write(dir.join("data").join("7952987A").join("settings.ini"), "crowd_density = 50%\n").unwrap();
        std::fs::write(dir.join("data").join("7952987A").join("saves").join("slot0.sav"), "save-v1").unwrap();
        std::fs::write(dir.join("cache").join("pipe.bin"), "cache-v1").unwrap();

        let root = Root::at(&dir);
        assert!(previous_backup(&root).is_none());
        backup_current(&root).unwrap();
        let info = previous_backup(&root).expect("backup should exist");
        assert_eq!(info.version, "1.9.4");

        std::fs::write(dir.join("VERSION"), "1.9.5\n").unwrap();
        std::fs::write(dir.join("launcher.ini"), "upscaler = dlss quality\n").unwrap();
        std::fs::write(dir.join("bin").join("clancy.exe"), "new-clancy").unwrap();
        std::fs::write(dir.join("bin").join("shader-replace").join("new.dxil"), "new-shader").unwrap();
        std::fs::write(dir.join("data").join("7952987A").join("settings.ini"), "crowd_density = 100%\n").unwrap();
        std::fs::write(dir.join("data").join("7952987A").join("saves").join("slot1.sav"), "save-v2").unwrap();
        std::fs::write(dir.join("cache").join("pipe2.bin"), "cache-v2").unwrap();

        let progress = Progress::default();
        let restored = restore_previous(&root, &progress).unwrap();
        assert_eq!(restored, "1.9.4");
        assert_eq!(std::fs::read_to_string(dir.join("VERSION")).unwrap(), "1.9.4\n");
        assert_eq!(std::fs::read_to_string(dir.join("launcher.ini")).unwrap(), "upscaler = fsr quality\n");
        assert_eq!(std::fs::read_to_string(dir.join("bin").join("clancy.exe")).unwrap(), "old-clancy");
        assert!(dir.join("bin").join("shader-replace").join("old.dxil").is_file());
        assert!(!dir.join("bin").join("shader-replace").join("new.dxil").exists());
        assert_eq!(std::fs::read_to_string(dir.join("data").join("7952987A").join("settings.ini")).unwrap(), "crowd_density = 50%\n");
        assert_eq!(std::fs::read_to_string(dir.join("data").join("7952987A").join("saves").join("slot0.sav")).unwrap(), "save-v1");
        assert_eq!(std::fs::read_to_string(dir.join("data").join("7952987A").join("saves").join("slot1.sav")).unwrap(), "save-v2");
        assert_eq!(std::fs::read_to_string(dir.join("cache").join("pipe.bin")).unwrap(), "cache-v1");
        assert_eq!(std::fs::read_to_string(dir.join("cache").join("pipe2.bin")).unwrap(), "cache-v2");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
