//! Live playtime counter and per-session history sharing `data\<title_id>\playtime.txt` with `clancy.exe`.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const DEFAULT_TITLE_ID: &str = "7952987A";
const ACTIVE_REFRESH: Duration = Duration::from_secs(15);
const IDLE_REFRESH: Duration = Duration::from_secs(5);
const MAX_SESSIONS: usize = 200;

/// One completed play session stored in `playtime-sessions.txt`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionRecord {
    pub started_unix: i64,
    pub ended_unix: i64,
    pub duration_secs: u64,
}

/// Resolves `data\<title_id>\playtime.txt` for the active layer and settings.
pub fn path(s: &crate::settings::Settings, layer: Option<&crate::paths::Layer>) -> Option<PathBuf> {
    let data = &layer?.data;
    if let Some(id) = crate::paths::title_id(s.get("game_dir")) {
        return Some(data.join(id).join("playtime.txt"));
    }
    let fallback = data.join(DEFAULT_TITLE_ID).join("playtime.txt");
    fallback.is_file().then_some(fallback)
}

/// Resolves `data\<title_id>\playtime-sessions.txt` alongside `playtime.txt`.
pub fn sessions_path(playtime_path: &Path) -> PathBuf {
    playtime_path.with_file_name("playtime-sessions.txt")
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

/// Reads completed sessions from `playtime-sessions.txt`, ordered newest first.
pub fn read_sessions(path: &Path) -> io::Result<Vec<SessionRecord>> {
    let mut records = read_sessions_chronological(path)?;
    records.reverse();
    Ok(records)
}

fn read_sessions_chronological(path: &Path) -> io::Result<Vec<SessionRecord>> {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut out = Vec::new();
    for line in text.lines() {
        let mut parts = line.trim().split('\t');
        let (Some(start), Some(end), Some(dur), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let (Ok(started_unix), Ok(ended_unix), Ok(duration_secs)) =
            (start.parse::<i64>(), end.parse::<i64>(), dur.parse::<u64>())
        else {
            continue;
        };
        if duration_secs == 0 {
            continue;
        }
        out.push(SessionRecord {
            started_unix,
            ended_unix: ended_unix.max(started_unix),
            duration_secs,
        });
    }
    Ok(out)
}

/// Appends one completed session atomically, keeping at most [`MAX_SESSIONS`] entries,
/// and returns the updated list ordered newest first.
pub fn append_session(playtime_path: &Path, record: SessionRecord) -> io::Result<Vec<SessionRecord>> {
    let path = sessions_path(playtime_path);
    for attempt in 0..4 {
        match try_append_session(&path, record) {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && attempt < 3 => {
                std::thread::sleep(Duration::from_millis(5));
            }
            result => return result,
        }
    }
    try_append_session(&path, record)
}

fn try_append_session(path: &Path, record: SessionRecord) -> io::Result<Vec<SessionRecord>> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let _lock = lock_file(path)?;
    let mut records = read_sessions_chronological(path)?;
    if record.duration_secs > 0 {
        records.push(record);
        if records.len() > MAX_SESSIONS {
            let drop_n = records.len() - MAX_SESSIONS;
            records.drain(..drop_n);
        }
        let temp = path.with_extension("tmp");
        let mut file = File::create(&temp)?;
        for r in &records {
            writeln!(file, "{}\t{}\t{}", r.started_unix, r.ended_unix, r.duration_secs)?;
        }
        file.sync_all()?;
        drop(file);
        fs::rename(temp, path)?;
    }
    records.reverse();
    Ok(records)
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
    let _lock = lock_file(path)?;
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

fn lock_file(path: &Path) -> io::Result<File> {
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
    started_unix: i64,
    base_disk_secs: u64,
}

#[derive(Default)]
pub struct Tracker {
    path: Option<PathBuf>,
    disk_secs: u64,
    last_refresh: Option<Instant>,
    active: Option<ActiveSession>,
    sessions: Vec<SessionRecord>,
}

impl Tracker {
    /// Advances tracker state using the current wall-clock Unix timestamp.
    pub fn tick(&mut self, running: bool, path: Option<PathBuf>, now: Instant) {
        self.tick_at(running, path, now, crate::paths::unix_now());
    }

    /// Advances tracker state based on whether the game is running and the current playtime file.
    pub fn tick_at(&mut self, running: bool, path: Option<PathBuf>, now: Instant, now_unix: i64) {
        if self.active.is_none() && self.path != path {
            self.path = path;
            self.disk_secs = self.path.as_deref().and_then(|p| read_total(p).ok()).unwrap_or(0);
            self.sessions = self
                .path
                .as_deref()
                .and_then(|p| read_sessions(&sessions_path(p)).ok())
                .unwrap_or_default();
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
                        started_unix: now_unix,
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
            let elapsed = now.saturating_duration_since(session.started).as_secs();
            let expected = session.base_disk_secs.saturating_add(elapsed);
            if let Some(p) = self.path.as_deref() {
                if let Ok(saved) = save_at_least(p, expected) {
                    self.disk_secs = saved;
                } else {
                    self.disk_secs = self.disk_secs.max(expected);
                }
            } else {
                self.disk_secs = self.disk_secs.max(expected);
            }
            if elapsed > 0 {
                let record = SessionRecord {
                    started_unix: session.started_unix,
                    ended_unix: now_unix.max(session.started_unix),
                    duration_secs: elapsed,
                };
                if let Some(p) = self.path.as_deref()
                    && let Ok(updated) = append_session(p, record)
                {
                    self.sessions = updated;
                } else {
                    self.sessions.insert(0, record);
                    self.sessions.truncate(MAX_SESSIONS);
                }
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

    /// Completed sessions ordered newest first.
    pub fn sessions(&self) -> &[SessionRecord] {
        &self.sessions
    }

    /// Wall-clock Unix start time of the active session, if the game is running.
    pub fn active_started_unix(&self) -> Option<i64> {
        self.active.as_ref().map(|s| s.started_unix)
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
        tracker.tick_at(false, Some(file.clone()), t0, 1_000);
        assert_eq!(tracker.snapshot(t0), Snapshot { total_secs: 100, session_secs: None });

        // Session 1: game crashes / is force-ended without writing playtime.txt.
        tracker.tick_at(true, Some(file.clone()), t0 + Duration::from_secs(1), 1_001);
        assert_eq!(
            tracker.snapshot(t0 + Duration::from_secs(26)),
            Snapshot { total_secs: 125, session_secs: Some(25) }
        );
        tracker.tick_at(false, Some(file.clone()), t0 + Duration::from_secs(26), 1_026);
        assert_eq!(read_total(&file).unwrap(), 125);
        assert_eq!(
            tracker.snapshot(t0 + Duration::from_secs(26)),
            Snapshot { total_secs: 125, session_secs: None }
        );

        // Session 2: game checkpoints its own total (170) before exiting -> must not double-count.
        tracker.tick_at(true, Some(file.clone()), t0 + Duration::from_secs(30), 1_030);
        fs::write(&file, "170\n").unwrap();
        tracker.tick_at(false, Some(file.clone()), t0 + Duration::from_secs(70), 1_070);
        assert_eq!(read_total(&file).unwrap(), 170);
        assert_eq!(
            tracker.snapshot(t0 + Duration::from_secs(70)),
            Snapshot { total_secs: 170, session_secs: None }
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn records_and_loads_session_history_newest_first_with_cap() {
        let dir = std::env::temp_dir().join(format!("clancy-launcher-sessions-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("playtime.txt");
        let log = sessions_path(&file);
        fs::write(&file, "0\n").unwrap();
        // Malformed and zero-duration lines must be ignored.
        fs::write(&log, "bad line\n10\t20\t0\n100\t160\t60\n").unwrap();

        let t0 = Instant::now();
        let mut tracker = Tracker::default();
        tracker.tick_at(false, Some(file.clone()), t0, 200);
        assert_eq!(
            tracker.sessions(),
            &[SessionRecord { started_unix: 100, ended_unix: 160, duration_secs: 60 }]
        );

        // 0-second session must not be recorded.
        tracker.tick_at(true, Some(file.clone()), t0 + Duration::from_secs(1), 201);
        assert_eq!(tracker.active_started_unix(), Some(201));
        tracker.tick_at(false, Some(file.clone()), t0 + Duration::from_secs(1), 201);
        assert_eq!(tracker.sessions().len(), 1);
        assert_eq!(tracker.active_started_unix(), None);

        // Real session is prepended (newest first) and persists across reload.
        tracker.tick_at(true, Some(file.clone()), t0 + Duration::from_secs(2), 300);
        tracker.tick_at(false, Some(file.clone()), t0 + Duration::from_secs(92), 390);
        let reloaded = read_sessions(&log).unwrap();
        assert_eq!(
            reloaded,
            vec![
                SessionRecord { started_unix: 300, ended_unix: 390, duration_secs: 90 },
                SessionRecord { started_unix: 100, ended_unix: 160, duration_secs: 60 },
            ]
        );

        // Cap enforcement keeps only the newest MAX_SESSIONS entries.
        for i in 0..MAX_SESSIONS {
            let start = 1_000 + i as i64 * 10;
            append_session(&file, SessionRecord { started_unix: start, ended_unix: start + 5, duration_secs: 5 }).unwrap();
        }
        let capped = read_sessions(&log).unwrap();
        assert_eq!(capped.len(), MAX_SESSIONS);
        assert_eq!(capped[0].started_unix, 1_000 + (MAX_SESSIONS as i64 - 1) * 10);
        assert_eq!(capped[MAX_SESSIONS - 1].started_unix, 1_000);

        let _ = fs::remove_dir_all(&dir);
    }
}
