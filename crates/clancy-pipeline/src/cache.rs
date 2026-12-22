use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{Context, Result};

use crate::Converter;

/// Identifies one conversion result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CacheKey(blake3::Hash);

impl CacheKey {
    pub fn new(converter: &dyn Converter, input: &[u8]) -> Self {
        let mut h = blake3::Hasher::new();
        h.update(converter.id().as_bytes());
        h.update(&[0]);
        h.update(&converter.version().to_le_bytes());
        h.update(input);
        CacheKey(h.finalize())
    }

    pub fn to_hex(&self) -> String {
        self.0.to_hex().to_string()
    }
}

/// How [`Cache::get_or_convert`] makes a new entry safe from a crash of the
/// system or a power loss after it is published.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Durability {
    /// Each entry is flushed to disk before it is renamed into place: one
    /// flush of the disk per entry, on the converting thread.
    SyncEach,
    /// No flush: each entry ends in a trailer of its BLAKE3 and a mark,
    /// which [`read_entry`] checks. A crash of the process still leaves the
    /// written pages to the system, which writes them; one of the system or
    /// of the power can leave a published entry whose pages never reached
    /// the disk (read back as zeros), which the trailer, or the reader's own
    /// decoding where the zeros took the trailer too, refuses.
    Checked,
}

/// Content-addressed store under the user's cache directory.
#[derive(Debug, Clone)]
pub struct Cache {
    root: PathBuf,
    durability: Durability,
}

/// The mark ending an entry written with [`Durability::Checked`]:
/// `[payload][BLAKE3 of the payload: 32 bytes][TRAILER_MARK]`.
const TRAILER_MARK: &[u8; 8] = b"CLYCHK1\0";
const TRAILER_HASH_LEN: usize = 32;
const TRAILER_LEN: usize = TRAILER_HASH_LEN + TRAILER_MARK.len();

/// What an entry's bytes say about themselves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Integrity {
    /// The trailer matched; it was cut off, the payload remains.
    Verified,
    /// No trailer: an entry written with [`Durability::SyncEach`] (or by a
    /// build before the trailer), taken as it is.
    Plain,
    /// A trailer whose hash is not the payload's: a write cut short.
    Torn,
}

/// Checks `bytes`' trailer and cuts it off in place when it matches.
fn verify_trailer(bytes: &mut Vec<u8>) -> Integrity {
    let len = bytes.len();
    if len < TRAILER_LEN || !bytes.ends_with(TRAILER_MARK) {
        return Integrity::Plain;
    }
    let payload = len - TRAILER_LEN;
    if blake3::hash(&bytes[..payload]).as_bytes()[..] != bytes[payload..payload + TRAILER_HASH_LEN] {
        return Integrity::Torn;
    }
    bytes.truncate(payload);
    Integrity::Verified
}

/// The trailer [`Durability::Checked`] writes after `payload`.
fn trailer(payload: &[u8]) -> [u8; TRAILER_LEN] {
    let mut out = [0u8; TRAILER_LEN];
    out[..TRAILER_HASH_LEN].copy_from_slice(blake3::hash(payload).as_bytes());
    out[TRAILER_HASH_LEN..].copy_from_slice(TRAILER_MARK);
    out
}

/// What [`read_entry`] found in an entry's file.
#[derive(Debug, PartialEq, Eq)]
pub enum Entry {
    /// The converter's output, its trailer (if any) checked and cut off.
    Output(Vec<u8>),
    /// A trailer that does not match: a write cut short by a crash of the
    /// system or a power loss. The caller converts again.
    Torn,
}

/// Reads the entry at `path` (from [`Cache::get_or_convert`]), whichever
/// [`Durability`] wrote it.
pub fn read_entry(path: &Path) -> std::io::Result<Entry> {
    let mut bytes = std::fs::read(path)?;
    Ok(match verify_trailer(&mut bytes) {
        Integrity::Verified | Integrity::Plain => Entry::Output(bytes),
        Integrity::Torn => Entry::Torn,
    })
}

impl Cache {
    /// Opens (creating) a cache at `root`. Refuses locations inside the repo.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        clancy_core::ensure_outside_repo(&root)?;
        std::fs::create_dir_all(&root).with_context(|| format!("creating {}", root.display()))?;
        Ok(Cache {
            root,
            durability: Durability::SyncEach,
        })
    }

    /// The same cache, writing new entries with `durability` (opened with
    /// [`Durability::SyncEach`]). Its readers read through [`read_entry`]
    /// with [`Durability::Checked`].
    #[must_use]
    pub fn with_durability(self, durability: Durability) -> Self {
        Cache { durability, ..self }
    }

    pub fn path_for(&self, key: &CacheKey) -> PathBuf {
        let hex = key.to_hex();
        self.root.join(&hex[..2]).join(&hex[2..])
    }

    /// Returns the cached output for `input`, converting it first if needed.
    pub fn get_or_convert(&self, converter: &dyn Converter, input: &[u8]) -> Result<PathBuf> {
        let looking = clancy_tracy::zone!("cache: look up");
        let key = CacheKey::new(converter, input);
        let path = self.path_for(&key);
        let found = is_usable(&path);
        drop(looking);
        if found {
            tracing::trace!(converter = converter.id(), key = %key.to_hex(), "cache: hit");
            return Ok(path);
        }
        // Skip the registry on hits; coalesce only concurrent misses for this path.
        let flight = Flight::new(&path);
        let _guard = flight.lock().lock().unwrap_or_else(|e| e.into_inner());
        if is_usable(&path) {
            return Ok(path.clone());
        }
        // A zero-length entry can only be torn: converter output is renamed
        // into place after a full write, and is never empty. Drop it so the
        // rename below publishes fresh output instead of the empty file
        // serving as a hit forever.
        if is_empty_file(&path) {
            let _ = std::fs::remove_file(&path);
        }
        let output = converter
            .convert(input)
            .with_context(|| format!("converter {} v{}", converter.id(), converter.version()))?;
        let _zone = clancy_tracy::zone!("cache: write");
        let dir = path.parent().expect("hashed path has a parent");
        std::fs::create_dir_all(dir)?;
        // Write-then-rename so readers never see partial output. A stale
        // `.tmp-*` leftover from a previously crashed process must not
        // poison the conversion: retry with a fresh name on AlreadyExists.
        let tmp;
        let mut file = loop {
            let candidate = tempfile_in(dir);
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&candidate)
            {
                Ok(file) => {
                    tmp = candidate;
                    break file;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        };
        let written = file.write_all(&output).and_then(|()| match self.durability {
            // Synced before it is published, so a crash cannot leave a
            // renamed entry whose contents never reached the disk.
            Durability::SyncEach => file.sync_all(),
            // Published at once; its trailer tells a torn one ([`read_entry`]).
            Durability::Checked => file.write_all(&trailer(&output)),
        });
        drop(file);
        let published = written.and_then(|()| std::fs::rename(&tmp, &path));
        if published.is_err() {
            let _ = std::fs::remove_file(&tmp);
            // A concurrent process may have published the same key while we
            // converted. If the destination now exists, treat it as a hit.
            if is_usable(&path) {
                return Ok(path.clone());
            }
        }
        published?;
        Ok(path.clone())
    }
}

/// Whether `path` holds usable cache output: an existing non-empty file.
/// A zero-length file is torn output (entries are published by renaming a
/// fully written temp file, and converter output is never empty), so it
/// must not satisfy a hit.
fn is_usable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() > 0)
}

fn is_empty_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == 0)
}

type FlightMap = HashMap<PathBuf, Arc<Mutex<()>>>;

fn flights() -> &'static Mutex<FlightMap> {
    static FLIGHTS: OnceLock<Mutex<FlightMap>> = OnceLock::new();
    FLIGHTS.get_or_init(Mutex::default)
}

struct Flight<'a> {
    path: &'a Path,
    lock: Option<Arc<Mutex<()>>>,
}

impl<'a> Flight<'a> {
    fn new(path: &'a Path) -> Self {
        let mut active = flights().lock().unwrap_or_else(|e| e.into_inner());
        let lock = match active.get(path) {
            Some(lock) => Arc::clone(lock),
            None => Arc::clone(active.entry(path.to_path_buf()).or_default()),
        };
        Self {
            path,
            lock: Some(lock),
        }
    }

    fn lock(&self) -> &Mutex<()> {
        self.lock.as_deref().expect("live flight")
    }
}

impl Drop for Flight<'_> {
    fn drop(&mut self) {
        let mut active = flights().lock().unwrap_or_else(|e| e.into_inner());
        // Release our Arc under the registry lock, otherwise two departing callers
        // could both see a remaining caller and neither remove the entry.
        drop(self.lock.take());
        if active
            .get(self.path)
            .is_some_and(|lock| Arc::strong_count(lock) == 1)
        {
            active.remove(self.path);
        }
    }
}

static TMP_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn tempfile_in(dir: &Path) -> PathBuf {
    use std::sync::atomic::Ordering;
    let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    dir.join(format!(".tmp-{}-{n}", std::process::id()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Barrier, Condvar};
    use std::time::Duration;

    struct TestDir(Cache);

    impl TestDir {
        fn new() -> Self {
            let root = tempfile_in(&std::env::temp_dir());
            std::fs::create_dir(&root).unwrap();
            Self(Cache {
                root,
                durability: Durability::SyncEach,
            })
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0.root);
        }
    }

    struct TestConverter<F>(F);

    impl<F: Fn(&[u8]) -> Result<Vec<u8>> + Send + Sync> Converter for TestConverter<F> {
        fn id(&self) -> &'static str {
            "test.cache"
        }
        fn version(&self) -> u32 {
            1
        }
        fn convert(&self, input: &[u8]) -> Result<Vec<u8>> {
            (self.0)(input)
        }
    }

    #[test]
    fn one_cold_conversion_for_concurrent_requests() {
        const WORKERS: usize = 16;
        let dir = TestDir::new();
        let cache = &dir.0;
        let start = Barrier::new(WORKERS);
        let calls = AtomicUsize::new(0);
        let converter = TestConverter(|input: &[u8]| {
            calls.fetch_add(1, Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(50));
            Ok(input.iter().rev().copied().collect())
        });
        std::thread::scope(|scope| {
            for _ in 0..WORKERS {
                let (start, converter) = (&start, &converter);
                scope.spawn(move || {
                    start.wait();
                    let path = cache.get_or_convert(converter, b"test").unwrap();
                    assert_eq!(std::fs::read(path).unwrap(), b"tset");
                });
            }
        });
        let warm = cache.get_or_convert(&converter, b"test").unwrap();
        assert_eq!(std::fs::read(&warm).unwrap(), b"tset");
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert!(!flights().lock().unwrap().contains_key(&warm));
    }

    #[test]
    fn different_keys_can_convert_in_parallel() {
        let dir = TestDir::new();
        let cache = &dir.0;
        let entered = (Mutex::new(0usize), Condvar::new());
        let converter = TestConverter(|input: &[u8]| {
            let (count, ready) = &entered;
            let mut count = count.lock().unwrap();
            *count += 1;
            ready.notify_all();
            let (_count, deadline) = ready
                .wait_timeout_while(count, Duration::from_secs(3), |n| *n < 2)
                .unwrap();
            assert!(!deadline.timed_out(), "independent keys were serialized");
            Ok(input.to_vec())
        });
        std::thread::scope(|scope| {
            for input in [b"one", b"two"] {
                let converter = &converter;
                scope.spawn(move || {
                    let path = cache.get_or_convert(converter, input).unwrap();
                    assert_eq!(std::fs::read(path).unwrap(), input);
                });
            }
        });
    }

    #[test]
    fn stale_tmp_file_does_not_poison_conversion() {
        let dir = TestDir::new();
        let cache = &dir.0;
        let converter = TestConverter(|input: &[u8]| Ok(input.to_vec()));
        let key = CacheKey::new(&converter, b"stale-tmp");
        let path = cache.path_for(&key);
        let out_dir = path.parent().unwrap();
        std::fs::create_dir_all(out_dir).unwrap();
        // Occupy the next batch of temp names this process would generate so
        // the write path is guaranteed to hit a stale `.tmp-*` file.
        let base = TMP_COUNTER.load(Ordering::Relaxed);
        for i in base..base + 64 {
            let stale = out_dir.join(format!(".tmp-{}-{i}", std::process::id()));
            std::fs::write(&stale, b"junk").unwrap();
        }
        let published = cache
            .get_or_convert(&converter, b"stale-tmp")
            .expect("stale .tmp file must not fail the conversion");
        assert_eq!(std::fs::read(&published).unwrap(), b"stale-tmp");
    }

    #[test]
    fn failed_conversion_can_be_retried() {
        let dir = TestDir::new();
        let calls = AtomicUsize::new(0);
        let converter = TestConverter(|input: &[u8]| {
            anyhow::ensure!(calls.fetch_add(1, Ordering::Relaxed) != 0, "first attempt");
            Ok(input.to_vec())
        });
        assert!(dir.0.get_or_convert(&converter, b"retry").is_err());
        let path = dir.0.get_or_convert(&converter, b"retry").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"retry");
        assert!(!flights().lock().unwrap().contains_key(&path));
    }

    #[test]
    fn zero_length_entry_is_reconverted() {
        let dir = TestDir::new();
        let cache = &dir.0;
        let calls = AtomicUsize::new(0);
        let converter = TestConverter(|input: &[u8]| {
            calls.fetch_add(1, Ordering::Relaxed);
            Ok(input.iter().rev().copied().collect())
        });
        let key = CacheKey::new(&converter, b"torn");
        let path = cache.path_for(&key);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"").unwrap();
        let published = cache.get_or_convert(&converter, b"torn").unwrap();
        assert_eq!(std::fs::read(&published).unwrap(), b"nrot");
        assert_eq!(
            calls.load(Ordering::Relaxed),
            1,
            "empty entry must reconvert"
        );
        // The repaired entry now hits without reconverting again.
        let warm = cache.get_or_convert(&converter, b"torn").unwrap();
        assert_eq!(std::fs::read(&warm).unwrap(), b"nrot");
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    /// `payload` as [`Durability::Checked`] writes it, worked out from the
    /// format's definition.
    fn checked(payload: &[u8]) -> Vec<u8> {
        let mut bytes = payload.to_vec();
        bytes.extend_from_slice(blake3::hash(payload).as_bytes());
        bytes.extend_from_slice(b"CLYCHK1\0");
        bytes
    }

    #[test]
    fn each_durability_writes_its_format_and_reads_back_the_output() {
        let converter = TestConverter(|input: &[u8]| Ok(input.to_vec()));
        for (durability, on_disk) in [
            (Durability::SyncEach, b"payload".to_vec()),
            (Durability::Checked, checked(b"payload")),
        ] {
            let dir = TestDir::new();
            let cache = dir.0.clone().with_durability(durability);
            let path = cache.get_or_convert(&converter, b"payload").unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), on_disk, "{durability:?}");
            assert_eq!(read_entry(&path).unwrap(), Entry::Output(b"payload".to_vec()), "{durability:?}");
        }
    }

    #[test]
    fn a_plain_entry_reads_as_it_is_under_either_durability() {
        // Entries of builds that synced each one (and of `SyncEach`): no
        // trailer, longer and shorter than one.
        let long = b"an entry written before the trailer, well over forty bytes".to_vec();
        for plain in [long, b"short".to_vec(), b"CLYCHK1\0".to_vec()] {
            let mut bytes = plain.clone();
            assert_eq!(verify_trailer(&mut bytes), Integrity::Plain);
            assert_eq!(bytes, plain);
        }
    }

    #[test]
    fn a_torn_checked_entry_is_refused_and_converted_again() {
        let stored = checked(b"the translation as written");
        let payload = b"the translation as written".len();
        // A bit flipped in the payload, in the hash; pages of the payload
        // that never reached the disk (zeros) under a trailer that did.
        let mut zeroed = stored.clone();
        zeroed[..payload].fill(0);
        let mut flipped = stored.clone();
        flipped[3] ^= 1;
        let mut hash = stored.clone();
        hash[payload + 5] ^= 1;
        for (what, torn) in [("payload", flipped), ("hash", hash), ("zeroed payload", zeroed)] {
            let mut bytes = torn.clone();
            assert_eq!(verify_trailer(&mut bytes), Integrity::Torn, "{what}");
            assert_eq!(bytes, torn, "{what}: a torn entry is left whole");
        }
        // Through the cache: the caller sees it torn, drops it, and the next
        // look-up converts again and publishes a good one.
        let dir = TestDir::new();
        let cache = dir.0.clone().with_durability(Durability::Checked);
        let calls = AtomicUsize::new(0);
        let converter = TestConverter(|input: &[u8]| {
            calls.fetch_add(1, Ordering::Relaxed);
            Ok(input.to_vec())
        });
        let path = cache.path_for(&CacheKey::new(&converter, b"again"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut torn = checked(b"again");
        torn[0] ^= 1;
        std::fs::write(&path, &torn).unwrap();
        let found = cache.get_or_convert(&converter, b"again").unwrap();
        assert_eq!(read_entry(&found).unwrap(), Entry::Torn);
        assert_eq!(calls.load(Ordering::Relaxed), 0, "a non-empty file is a hit until read");
        std::fs::remove_file(&found).unwrap();
        let made = cache.get_or_convert(&converter, b"again").unwrap();
        assert_eq!(read_entry(&made).unwrap(), Entry::Output(b"again".to_vec()));
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn a_checked_entry_whose_trailer_page_was_lost_reads_plain_with_zeros_after_it() {
        // The last page zeroed takes the mark with it: the entry reads as a
        // plain one of its full length, the zeros after the payload, for the
        // caller's decoding (which refuses bytes past its end) to refuse.
        let stored = checked(b"output");
        let mut bytes = stored.clone();
        let len = bytes.len();
        bytes[len - TRAILER_LEN..].fill(0);
        assert_eq!(verify_trailer(&mut bytes), Integrity::Plain);
        assert_eq!(bytes.len(), stored.len());
        assert!(bytes[b"output".len()..].iter().all(|&b| b == 0));
    }
}
