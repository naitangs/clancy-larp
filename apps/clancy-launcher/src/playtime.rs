//! Live playtime counter and persistence sharing `data\<title_id>\playtime.txt` with `clancy.exe`.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const DEFAULT_TITLE_ID: &str = "7952987A";
const ACTIVE_REFRESH: Duration = Duration::from_secs(15);
const IDLE_REFRESH: Duration = Duration::from_secs(5);

/// Resolves `data\<title_id>\playtime.txt` for the active layer and settings.
pub fn path(s: &crate::settings::Settings, layer: Option<&crate::paths::Layer>) -> Option<PathBuf> {
    let data = &layer?.data;
    if let Some(id) = crate::paths::title_id(s.get("game_dir")) {
        return Some(data.join(id).join("playtime.txt"));
    }
    let fallback = data.join(DEFAULT_TITLE_ID).join("playtime.txt");
    fallback.is_file().then_some(fallback)
}

/// Reads the persisted playtime total in seconds (`0` if the file does not exist).
pub fn read_total(path: &Path) -> io::Result<u64> {
    match fs::read_to_string(path) {
        Ok(text) => text
            .trim()
            .parse()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid playtime total")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(0),
        Err(e) => Err(e),
    }
}

/// Writes `minimum_total` atomically only when it exceeds what is already saved on disk,
/// preventing double-counting with `clancy.exe`'s own checkpoints.
pub fn save_at_least(path: &Path, minimum_total: u64) -> io::Result<u64> {
    for attempt in 0..4 {
        match try_save_at_least(path, minimum_total) {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && attempt < 3 => {
                std::thread::sleep(Duration::from_millis(5));
            }
            result => return result,
        }
    }
    try_save_at_least(path, minimum_total)
}

fn try_save_at_least(path: &Path, minimum_total: u64) -> io::Result<u64> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let _lock = lock_total(path)?;
    let existed = path.exists();
    let disk_total = read_total(path)?;
    let final_total = disk_total.max(minimum_total);
    if final_total > disk_total || (!existed && final_total > 0) {
        let temp = path.with_extension("tmp");
        let mut file = File::create(&temp)?;
        writeln!(file, "{final_total}")?;
        file.sync_all()?;
        drop(file);
        fs::rename(temp, path)?;
    }
    Ok(final_total)
}

fn lock_total(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_extension("lock"))?;
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::ERROR_LOCK_VIOLATION;
        use windows_sys::Win32::Storage::FileSystem::{
            LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx,
        };
        // SAFETY: synchronous file handle, offset zero, live zeroed OVERLAPPED.
        // Closing the file releases the lock even if the process terminates.
        let ok = unsafe {
            LockFileEx(
                file.as_raw_handle(),
                LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                0,
                1,
                0,
                &mut std::mem::zeroed(),
            )
        };
        if ok == 0 {
            let e = io::Error::last_os_error();
            return Err(if e.raw_os_error() == Some(ERROR_LOCK_VIOLATION as i32) {
                io::ErrorKind::WouldBlock.into()
            } else {
                e
            });
        }
    }
    Ok(file)
}

/// Formats total seconds as `Xh YYm ZZs`, `Xm YYs`, or `Xs`.
pub fn format_total(secs: u64) -> String {
    if secs >= 3600 {
        format!("{}h {:02}m {:02}s", secs / 3600, (secs % 3600) / 60, secs % 60)
    } else if secs >= 60 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

/// Formats an active session duration as `HH:MM:SS`.
pub fn format_session(secs: u64) -> String {
    format!("{:02}:{:02}:{:02}", secs / 3600, (secs % 3600) / 60, secs % 60)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub total_secs: u64,
    pub session_secs: Option<u64>,
}

struct ActiveSession {
    started: Instant,
    base_disk_secs: u64,
}

#[derive(Default)]
pub struct Tracker {
    path: Option<PathBuf>,
    disk_secs: u64,
    last_refresh: Option<Instant>,
    active: Option<ActiveSession>,
}

impl Tracker {
    /// Advances tracker state based on whether the game is running and the current playtime file.
    pub fn tick(&mut self, running: bool, path: Option<PathBuf>, now: Instant) {
        if self.active.is_none() && self.path != path {
            self.path = path;
            self.disk_secs = self.path.as_deref().and_then(|p| read_total(p).ok()).unwrap_or(0);
            self.last_refresh = Some(now);
        }
        if running {
            match &self.active {
                None => {
                    if let Some(p) = self.path.as_deref()
                        && let Ok(total) = read_total(p)
                    {
                        self.disk_secs = total;
                    }
                    self.active = Some(ActiveSession {
                        started: now,
                        base_disk_secs: self.disk_secs,
                    });
                    self.last_refresh = Some(now);
                }
                Some(_) => {
                    if self.last_refresh.is_none_or(|t| now.saturating_duration_since(t) >= ACTIVE_REFRESH) {
                        if let Some(p) = self.path.as_deref()
                            && let Ok(total) = read_total(p)
                        {
                            self.disk_secs = self.disk_secs.max(total);
                        }
                        self.last_refresh = Some(now);
                    }
                }
            }
        } else if let Some(session) = self.active.take() {
            let expected = session
                .base_disk_secs
                .saturating_add(now.saturating_duration_since(session.started).as_secs());
            if let Some(p) = self.path.as_deref() {
                if let Ok(saved) = save_at_least(p, expected) {
                    self.disk_secs = saved;
                } else {
                    self.disk_secs = self.disk_secs.max(expected);
                }
            } else {
                self.disk_secs = self.disk_secs.max(expected);
            }
            self.last_refresh = Some(now);
        } else if self.last_refresh.is_none_or(|t| now.saturating_duration_since(t) >= IDLE_REFRESH) {
            if let Some(p) = self.path.as_deref()
                && let Ok(total) = read_total(p)
            {
                self.disk_secs = total;
            }
            self.last_refresh = Some(now);
        }
    }

    pub fn snapshot(&self, now: Instant) -> Snapshot {
        match &self.active {
            Some(s) => {
                let session = now.saturating_duration_since(s.started).as_secs();
                let total = self.disk_secs.max(s.base_disk_secs.saturating_add(session));
                Snapshot { total_secs: total, session_secs: Some(session) }
            }
            None => Snapshot { total_secs: self.disk_secs, session_secs: None },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_total_and_session_durations() {
        assert_eq!(format_total(0), "0s");
        assert_eq!(format_total(59), "59s");
        assert_eq!(format_total(60), "1m 00s");
        assert_eq!(format_total(3599), "59m 59s");
        assert_eq!(format_total(3600), "1h 00m 00s");
        assert_eq!(format_total(45_929), "12h 45m 29s");

        assert_eq!(format_session(0), "00:00:00");
        assert_eq!(format_session(59), "00:00:59");
        assert_eq!(format_session(60), "00:01:00");
        assert_eq!(format_session(3599), "00:59:59");
        assert_eq!(format_session(3600), "01:00:00");
        assert_eq!(format_session(45_929), "12:45:29");
    }

    #[test]
    fn tracker_counts_live_and_persists_without_double_counting() {
        let dir = std::env::temp_dir().join(format!("clancy-launcher-playtime-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("playtime.txt");
        fs::write(&file, "100\n").unwrap();

        let t0 = Instant::now();
        let mut tracker = Tracker::default();
        tracker.tick(false, Some(file.clone()), t0);
        assert_eq!(tracker.snapshot(t0), Snapshot { total_secs: 100, session_secs: None });

        // Session 1: game crashes / is force-ended without writing playtime.txt.
        tracker.tick(true, Some(file.clone()), t0 + Duration::from_secs(1));
        assert_eq!(
            tracker.snapshot(t0 + Duration::from_secs(26)),
            Snapshot { total_secs: 125, session_secs: Some(25) }
        );
        tracker.tick(false, Some(file.clone()), t0 + Duration::from_secs(26));
        assert_eq!(read_total(&file).unwrap(), 125);
        assert_eq!(
            tracker.snapshot(t0 + Duration::from_secs(26)),
            Snapshot { total_secs: 125, session_secs: None }
        );

        // Session 2: game checkpoints its own total (170) before exiting -> must not double-count.
        tracker.tick(true, Some(file.clone()), t0 + Duration::from_secs(30));
        fs::write(&file, "170\n").unwrap();
        tracker.tick(false, Some(file.clone()), t0 + Duration::from_secs(70));
        assert_eq!(read_total(&file).unwrap(), 170);
        assert_eq!(
            tracker.snapshot(t0 + Duration::from_secs(70)),
            Snapshot { total_secs: 170, session_secs: None }
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
