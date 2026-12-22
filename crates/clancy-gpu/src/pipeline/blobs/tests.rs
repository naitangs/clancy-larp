use std::cell::RefCell;
use std::fs;

use windows::Win32::Foundation::{E_ABORT, E_INVALIDARG};

use super::*;

const PSO: &str = "0123456789abcdef0123456789abcdef";
const A: WindowsIdentity = WindowsIdentity {
    adapter: [0xA1; 32],
    driver: 10,
    pix: false,
};
const BLOB_A: &[u8] = b"driver blob made by A";
const BLOB_B: &[u8] = b"driver blob made by B";

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        // The clock alone is not enough: tests that start on other threads
        // in the same tick got one folder, and the first to end deleted it
        // under the others (a blob read back as compiled). The count makes
        // each name this process's own.
        static MADE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!("clancy-pso-test-{}-{nonce}-{seq}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Tests run on many threads, and each `Scratch` has to be its own: two
/// tests that start in the same clock tick must not share (and then delete)
/// one folder.
#[test]
fn scratch_folders_made_at_once_on_many_threads_are_all_different() {
    const THREADS: usize = 16;
    for _ in 0..50 {
        let start = std::sync::Barrier::new(THREADS);
        let paths: Vec<PathBuf> = std::thread::scope(|s| {
            let made: Vec<_> = (0..THREADS)
                .map(|_| {
                    s.spawn(|| {
                        start.wait();
                        let scratch = Scratch::new();
                        let path = scratch.0.clone();
                        std::mem::forget(scratch);
                        path
                    })
                })
                .collect();
            made.into_iter().map(|t| t.join().unwrap()).collect()
        });
        let mut unique = paths.clone();
        unique.sort();
        unique.dedup();
        for path in &unique {
            let _ = fs::remove_dir_all(path);
        }
        assert_eq!(unique.len(), paths.len(), "two scratch folders got one name");
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Call<T> {
    Accepted(T),
    Rejected(T),
    Compiled,
}

#[derive(Default)]
struct Driver(RefCell<Vec<Call<Vec<u8>>>>);

impl Driver {
    fn request(&self, store: &Store, own: &[u8], warmup: bool) -> bool {
        let (result, skipped) = unless_on_disk(warmup, || {
            pipeline_in(
                Some(store),
                PSO,
                "graphics",
                |cached| {
                    let mut calls = self.0.borrow_mut();
                    match cached {
                        Some(cached) if cached == own => {
                            calls.push(Call::Accepted(cached.to_vec()))
                        }
                        Some(cached) => {
                            calls.push(Call::Rejected(cached.to_vec()));
                            return Err(E_INVALIDARG.into());
                        }
                        None => calls.push(Call::Compiled),
                    }
                    Ok(Arc::<[u8]>::from(own))
                },
                |pso| Ok(pso.clone()),
            )
        });
        if skipped {
            assert_eq!(result.unwrap_err().code(), E_ABORT);
        } else {
            assert_eq!(&*result.unwrap(), own);
        }
        skipped
    }

    fn assert_calls(&self, expected: &[Call<&[u8]>]) {
        let calls = self.0.take();
        let actual: Vec<_> = calls
            .iter()
            .map(|call| match call {
                Call::Accepted(blob) => Call::Accepted(blob.as_slice()),
                Call::Rejected(blob) => Call::Rejected(blob.as_slice()),
                Call::Compiled => Call::Compiled,
            })
            .collect();
        assert_eq!(actual, expected);
    }
}

/// The in-process retention cap tests give their stores: the default's,
/// whatever `CLANCY_PIPELINE_BLOBS_MEMORY_MB` says in the environment.
const CAP: u64 = RETAINED_MB_DEFAULT << 20;

fn disk(root: &Path, identity: WindowsIdentity) -> Store {
    Store::new(root, Scope::NativeWindows(Some(identity)), CAP)
}

fn entry(store: &Store) -> PathBuf {
    path_of(store.entries.as_deref().unwrap(), PSO)
}

/// How long the writer may take to finish a store's entries before the
/// test calls it hung. Only a guard against a hang: the writer is one
/// thread below normal priority behind every test's entries, which a
/// loaded runner has taken more than 5 s to reach, so no test asserts how
/// soon an entry is written.
const HANG_GUARD: Duration = Duration::from_secs(120);

/// Waits until the writer has finished with every entry `store` gave it
/// (it takes each off `store.pending` once written, or once its write
/// failed), then asserts that the entry on disk is `blob`.
fn await_persistence(store: &Store, blob: &[u8]) {
    let path = entry(store);
    let began = Instant::now();
    while !store.pending.lock().unwrap().is_empty() {
        assert!(
            began.elapsed() < HANG_GUARD,
            "the writer still had {path:?} after {HANG_GUARD:?}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let bytes = [header(blob).as_slice(), blob].concat();
    assert!(
        fs::read(&path).is_ok_and(|actual| actual == bytes),
        "entry did not reach disk: {path:?}"
    );
}

#[test]
fn resident_warmup_materializes_a_graphics_blob_that_default_warmup_skips() {
    use super::super::make::Pending;

    let scratch = Scratch::new();
    let driver = Driver::default();
    let first_run = disk(&scratch.0, A);
    assert!(!driver.request(&first_run, BLOB_A, true));
    driver.assert_calls(&[Call::Compiled]);
    await_persistence(&first_run, BLOB_A);
    drop(first_run);

    let store = disk(&scratch.0, A);
    let default = Pending::new(Vec::new(), None);
    assert!(driver.request(&store, BLOB_A, default.needs_blob_only(false)));
    driver.assert_calls(&[]);
    assert!(default.release_if_unasked(false));

    let resident = Pending::new(Vec::new(), None);
    assert!(!driver.request(&store, BLOB_A, resident.needs_blob_only(true)));
    driver.assert_calls(&[Call::Accepted(BLOB_A)]);
    assert!(!resident.release_if_unasked(true));
}

fn a_b_a(identity_b: WindowsIdentity) {
    let scratch = Scratch::new();
    let driver = Driver::default();

    let a = disk(&scratch.0, A);
    assert!(
        !driver.request(&a, BLOB_A, true),
        "A's initial warmup must miss"
    );
    driver.assert_calls(&[Call::Compiled]);
    await_persistence(&a, BLOB_A);
    drop(a);

    let b = disk(&scratch.0, identity_b);
    assert!(
        !b.on_disk(PSO),
        "A's on-disk blob must not be a warmup hit for B"
    );
    assert!(!driver.request(&b, BLOB_B, true));
    driver.assert_calls(&[Call::Compiled]);
    await_persistence(&b, BLOB_B);
    drop(b);

    // Reopen with empty in-memory queues. Both entries must survive on disk.
    let a = disk(&scratch.0, A);
    let b = disk(&scratch.0, identity_b);
    for (store, blob) in [(&a, BLOB_A), (&b, BLOB_B)] {
        assert!(
            driver.request(store, blob, true),
            "warmup must find this configuration's file"
        );
        driver.assert_calls(&[]);
        assert!(!driver.request(store, blob, false));
        driver.assert_calls(&[Call::Accepted(blob)]);
    }
}

#[test]
fn adapter_change_preserves_both_blob_sets() {
    a_b_a(WindowsIdentity {
        adapter: [0xB2; 32],
        ..A
    });
}

#[test]
fn driver_change_preserves_both_blob_sets() {
    a_b_a(WindowsIdentity { driver: 20, ..A });
}

#[test]
fn pix_change_preserves_both_blob_sets() {
    a_b_a(WindowsIdentity { pix: true, ..A });
}

#[test]
fn legacy_windows_blobs_are_ignored_and_incomplete_identity_reuses_only_memory() {
    let scratch = Scratch::new();
    let driver = Driver::default();
    let legacy_blobs = [
        ("blobs", b"legacy default blob".as_slice()),
        ("blobs-pix", b"legacy PIX blob".as_slice()),
    ];
    for (folder, blob) in legacy_blobs {
        write(&scratch.0.join(folder), PSO, blob, false);
    }

    let memory = Store::new(&scratch.0, Scope::NativeWindows(None), CAP);
    assert!(memory.entries.is_none());
    assert!(!driver.request(&memory, BLOB_A, true));
    driver.assert_calls(&[Call::Compiled]);
    assert!(driver.request(&memory, BLOB_A, true));
    assert!(!driver.request(&memory, BLOB_A, false));
    driver.assert_calls(&[Call::Accepted(BLOB_A)]);
    drop(memory);

    let next_process = Store::new(&scratch.0, Scope::NativeWindows(None), CAP);
    assert!(!next_process.on_disk(PSO));
    assert_eq!(
        fs::read_dir(&scratch.0).unwrap().count(),
        legacy_blobs.len()
    );
    assert!(!driver.request(&next_process, BLOB_B, false));
    driver.assert_calls(&[Call::Compiled]);

    for pix in [false, true] {
        let store = disk(&scratch.0, WindowsIdentity { pix, ..A });
        assert!(!driver.request(&store, BLOB_A, true));
        driver.assert_calls(&[Call::Compiled]);
        await_persistence(&store, BLOB_A);
    }
    for (folder, blob) in legacy_blobs {
        assert_eq!(
            fs::read(path_of(&scratch.0.join(folder), PSO)).unwrap(),
            [header(blob).as_slice(), blob].concat()
        );
    }
}

#[test]
fn corrupt_or_refused_blob_is_repaired_once_and_other_scope_stays_warm() {
    let scratch = Scratch::new();
    let driver = Driver::default();
    let identity_b = WindowsIdentity { driver: 20, ..A };
    for (identity, blob) in [(A, BLOB_A), (identity_b, BLOB_B)] {
        let store = disk(&scratch.0, identity);
        driver.request(&store, blob, false);
        driver.assert_calls(&[Call::Compiled]);
        await_persistence(&store, blob);
    }

    let a = disk(&scratch.0, A);
    let path = entry(&a);
    let mut broken = fs::read(&path).unwrap();
    broken[HEADER] ^= 1;
    fs::write(&path, broken).unwrap();
    assert!(
        a.on_disk(PSO),
        "prewarm stat still sees a file of the expected size"
    );
    driver.request(&a, BLOB_A, false);
    driver.assert_calls(&[Call::Compiled]); // The failed checksum stopped the driver call.
    await_persistence(&a, BLOB_A);
    drop(a);

    let a = disk(&scratch.0, A);
    driver.request(&a, BLOB_A, false);
    driver.assert_calls(&[Call::Accepted(BLOB_A)]);

    let incompatible = b"intact blob the test driver will reject";
    write(a.entries.as_deref().unwrap(), PSO, incompatible, true);
    driver.request(&a, BLOB_A, false);
    driver.assert_calls(&[Call::Rejected(incompatible), Call::Compiled]);
    await_persistence(&a, BLOB_A);
    drop(a);

    let a = disk(&scratch.0, A);
    let b = disk(&scratch.0, identity_b);
    driver.request(&a, BLOB_A, false);
    driver.request(&b, BLOB_B, false);
    driver.assert_calls(&[Call::Accepted(BLOB_A), Call::Accepted(BLOB_B)]);
}

#[test]
fn wine_preserves_existing_blob_paths_and_reads() {
    let scratch = Scratch::new();
    let driver = Driver::default();
    let build = "0123456789abcdef";
    for (pix, vkd3d, folder) in [
        (false, None, "blobs"),
        (false, Some(build), "blobs-0123456789abcdef"),
        (true, Some(build), "blobs-pix"),
    ] {
        let legacy = scratch.0.join(folder);
        write(&legacy, PSO, BLOB_A, false);
        let store = Store::new(&scratch.0, Scope::Wine { pix, vkd3d }, CAP);
        assert_eq!(store.entries.as_deref(), Some(legacy.as_path()));
        assert!(driver.request(&store, BLOB_A, true));
        driver.assert_calls(&[]);
        driver.request(&store, BLOB_A, false);
        driver.assert_calls(&[Call::Accepted(BLOB_A)]);
    }
}

fn retained_names(retained: &Retained) -> Vec<&str> {
    retained.order.iter().map(|(name, _)| name.as_str()).collect()
}

/// The ledger matches the map: the same names, and bytes the sum of both.
fn assert_ledger(map: &HashMap<String, Arc<[u8]>>, retained: &Retained) {
    let mut names = retained_names(retained);
    names.sort_unstable();
    let mut keys: Vec<&str> = map.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(names, keys);
    let ledger: u64 = retained.order.iter().map(|(_, len)| *len as u64).sum();
    let held: u64 = map.values().map(|blob| blob.len() as u64).sum();
    assert_eq!(retained.bytes, ledger);
    assert_eq!(retained.bytes, held);
}

fn blob(len: usize) -> Arc<[u8]> {
    vec![0xAB; len].into()
}

#[test]
fn retained_blobs_evict_oldest_first_within_the_cap() {
    let (mut map, mut retained) = (HashMap::new(), Retained::default());
    retain(&mut map, &mut retained, "a", blob(4), 10);
    retain(&mut map, &mut retained, "b", blob(4), 10);
    assert_eq!(retained_names(&retained), ["a", "b"]);
    assert_eq!(retained.bytes, 8);
    retain(&mut map, &mut retained, "c", blob(4), 10);
    assert_eq!(retained_names(&retained), ["b", "c"]);
    assert!(!map.contains_key("a"));
    assert_ledger(&map, &retained);
    // Exactly at the cap stays.
    retain(&mut map, &mut retained, "d", blob(2), 10);
    assert_eq!(retained_names(&retained), ["b", "c", "d"]);
    assert_eq!(retained.bytes, 10);
    // One that needs two evicted.
    retain(&mut map, &mut retained, "e", blob(7), 10);
    assert_eq!(retained_names(&retained), ["d", "e"]);
    assert_eq!(retained.bytes, 9);
    assert_ledger(&map, &retained);
}

#[test]
fn a_retained_blob_replaced_is_counted_once_and_as_the_newest() {
    let (mut map, mut retained) = (HashMap::new(), Retained::default());
    retain(&mut map, &mut retained, "a", blob(4), 10);
    retain(&mut map, &mut retained, "b", blob(4), 10);
    let replacement = blob(3);
    retain(&mut map, &mut retained, "a", replacement.clone(), 10);
    assert_eq!(retained_names(&retained), ["b", "a"]);
    assert_eq!(retained.bytes, 7);
    assert!(Arc::ptr_eq(&map["a"], &replacement));
    assert_ledger(&map, &retained);
    // The oldest is now "b", not the replaced "a".
    retain(&mut map, &mut retained, "c", blob(4), 10);
    assert_eq!(retained_names(&retained), ["a", "c"]);
    assert_ledger(&map, &retained);
    // The same name again and again never drifts.
    for len in [1, 5, 2, 6] {
        retain(&mut map, &mut retained, "c", blob(len), 10);
        assert_ledger(&map, &retained);
    }
    assert_eq!(retained_names(&retained), ["a", "c"]);
    assert_eq!(retained.bytes, 9);
}

#[test]
fn a_blob_over_the_cap_is_not_retained_and_drops_the_one_it_replaces() {
    let (mut map, mut retained) = (HashMap::new(), Retained::default());
    retain(&mut map, &mut retained, "a", blob(4), 10);
    retain(&mut map, &mut retained, "big", blob(11), 10);
    assert_eq!(retained_names(&retained), ["a"]);
    assert!(!map.contains_key("big"));
    // A refused blob's replacement too large: the refused one goes as well.
    retain(&mut map, &mut retained, "a", blob(11), 10);
    assert!(map.is_empty());
    assert_eq!(retained.bytes, 0);
    assert_ledger(&map, &retained);
}

#[test]
fn a_cap_of_zero_retains_nothing() {
    let (mut map, mut retained) = (HashMap::new(), Retained::default());
    retain(&mut map, &mut retained, "a", blob(4), 0);
    retain(&mut map, &mut retained, "empty", blob(0), 0);
    assert!(map.is_empty());
    assert!(retained.order.is_empty());
    assert_eq!(retained.bytes, 0);
}

/// The cap a store is given is the one it keeps to, whatever the
/// environment says (`retained_cap_now` is read only for the run's store):
/// with 0, a store without a folder reuses nothing, and with room, the same
/// store reuses its blob.
#[test]
fn a_process_store_keeps_to_the_cap_it_is_given() {
    let scratch = Scratch::new();
    let driver = Driver::default();
    let none = Store::new(&scratch.0, Scope::NativeWindows(None), 0);
    assert!(none.entries.is_none());
    for _ in 0..2 {
        assert!(!driver.request(&none, BLOB_A, true), "nothing retained to pass over for");
        driver.assert_calls(&[Call::Compiled]);
        assert!(!none.on_disk(PSO));
    }
    assert!(none.pending.lock().unwrap().is_empty());

    let room = Store::new(&scratch.0, Scope::NativeWindows(None), BLOB_A.len() as u64);
    assert!(!driver.request(&room, BLOB_A, true));
    driver.assert_calls(&[Call::Compiled]);
    assert!(room.on_disk(PSO));
    assert!(driver.request(&room, BLOB_A, true), "retained: passed over");
    assert!(!driver.request(&room, BLOB_A, false));
    driver.assert_calls(&[Call::Accepted(BLOB_A)]);
}

#[test]
fn retained_cap_reads_megabytes_with_a_default() {
    assert_eq!(retained_cap(None, false), RETAINED_MB_DEFAULT << 20);
    assert_eq!(retained_cap(Some("not a number"), false), RETAINED_MB_DEFAULT << 20);
    assert_eq!(retained_cap(Some(" 16 "), false), 16 << 20);
    assert_eq!(retained_cap(Some("0"), false), 0);
    assert_eq!(retained_cap(Some(&u64::MAX.to_string()), false), u64::MAX);
}

#[test]
fn retained_cap_is_smaller_by_default_with_the_low_ram_mode_and_as_asked_otherwise() {
    assert_eq!(retained_cap(None, true), RETAINED_MB_LOW_RAM << 20);
    assert_eq!(retained_cap(Some("not a number"), true), RETAINED_MB_LOW_RAM << 20);
    // An asked cap wins whatever the mode.
    assert_eq!(retained_cap(Some("2048"), true), 2048 << 20);
    assert_eq!(retained_cap(Some("0"), true), 0);
}

#[test]
fn pipeline_blobs_switch_turns_off_only_on_zero_or_off() {
    assert!(blobs_switch(None));
    assert!(blobs_switch(Some("1")));
    assert!(blobs_switch(Some("")));
    assert!(!blobs_switch(Some("0")));
    assert!(!blobs_switch(Some(" 0 ")));
    assert!(!blobs_switch(Some("OFF")));
}

/// The only user of [`in_play`] among the tests, so no other test writes
/// these counters.
#[test]
fn in_play_splits_creations_from_their_blob_and_compiled() {
    let scratch = Scratch::new();
    let store = disk(&scratch.0, A);
    let driver = Driver::default();
    let (before_from_blob, before_compiled) = in_play_counts();

    // No entry yet: compiled without one, its blob kept for the next.
    in_play(|| driver.request(&store, BLOB_A, false));
    // The kept blob: created from it.
    in_play(|| driver.request(&store, BLOB_A, false));
    driver.assert_calls(&[Call::Compiled, Call::Accepted(BLOB_A)]);

    let (from_blob, compiled) = in_play_counts();
    assert_eq!(compiled.n, before_compiled.n + 1);
    assert_eq!(from_blob.n, before_from_blob.n + 1);
    assert!(compiled.total_ms >= before_compiled.total_ms);
    assert!(from_blob.total_ms >= before_from_blob.total_ms);

    // Outside `in_play` a creation is not counted.
    driver.request(&store, BLOB_A, false);
    driver.assert_calls(&[Call::Accepted(BLOB_A)]);
    assert_eq!(in_play_counts(), (from_blob, compiled));
}

#[test]
fn a_creation_error_names_a_lost_device_when_the_device_says_so() {
    use windows::Win32::Foundation::E_FAIL;
    use windows::Win32::Graphics::Dxgi::{DXGI_ERROR_DEVICE_HUNG, DXGI_ERROR_DEVICE_REMOVED};
    // A healthy device keeps the creation's own error.
    let kept = creation_error(E_INVALIDARG.into(), || Ok(()));
    assert_eq!(kept.code(), E_INVALIDARG);
    assert!(!device_lost(kept.code()));
    // A plain failure on a hung device is the device's.
    assert_eq!(creation_error(E_FAIL.into(), || Err(DXGI_ERROR_DEVICE_HUNG.into())).code(), DXGI_ERROR_DEVICE_HUNG);
    // A removal reason that is no loss keeps the creation's error.
    assert_eq!(creation_error(E_INVALIDARG.into(), || Err(E_FAIL.into())).code(), E_INVALIDARG);
    // A loss reported by the creation itself is not asked about again.
    let removed = creation_error(DXGI_ERROR_DEVICE_REMOVED.into(), || panic!("not asked"));
    assert_eq!(removed.code(), DXGI_ERROR_DEVICE_REMOVED);
}

/// Sets up `store` with `blob` on disk for [`PSO`].
fn with_entry(store: &Store, blob: &[u8]) {
    let driver = Driver::default();
    assert!(!driver.request(store, blob, false));
    await_persistence(store, blob);
}

#[test]
fn a_pipeline_refused_from_its_blob_on_a_lost_device_is_not_made_again() {
    use windows::Win32::Graphics::Dxgi::{
        DXGI_ERROR_DEVICE_HUNG, DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, DXGI_ERROR_DRIVER_INTERNAL_ERROR,
    };
    let scratch = Scratch::new();
    let store = disk(&scratch.0, A);
    with_entry(&store, BLOB_A);
    let bytes = fs::read(entry(&store)).unwrap();
    for code in
        [DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, DXGI_ERROR_DEVICE_HUNG, DXGI_ERROR_DRIVER_INTERNAL_ERROR]
    {
        let asked = RefCell::new(Vec::new());
        let made = pipeline_in(
            Some(&store),
            PSO,
            "graphics",
            |cached| -> windows::core::Result<()> {
                asked.borrow_mut().push(cached.is_some());
                Err(code.into())
            },
            |_| panic!("nothing made, no blob to keep"),
        );
        assert_eq!(made.unwrap_err().code(), code);
        assert_eq!(asked.into_inner(), [true], "made again after {code:?}");
        assert_eq!(fs::read(entry(&store)).unwrap(), bytes, "the entry is kept");
    }
}

#[test]
fn a_pipeline_refused_from_its_blob_for_memory_is_made_without_it() {
    use windows::Win32::Foundation::E_OUTOFMEMORY;
    let scratch = Scratch::new();
    let store = disk(&scratch.0, A);
    with_entry(&store, BLOB_A);
    let asked = RefCell::new(Vec::new());
    let made = pipeline_in(
        Some(&store),
        PSO,
        "graphics",
        |cached| {
            asked.borrow_mut().push(cached.is_some());
            match cached {
                Some(_) => Err(creation_error(E_OUTOFMEMORY.into(), || Ok(()))),
                None => Ok(7),
            }
        },
        |_| Ok(Arc::from(BLOB_B)),
    );
    assert_eq!(made.unwrap(), 7);
    assert_eq!(asked.into_inner(), [true, false]);
    await_persistence(&store, BLOB_B);
}

#[test]
fn blob_bytes_that_cannot_be_a_slice_are_none() {
    let bytes = b"a cached pipeline";
    // SAFETY: every case but the last is refused before the pointer is
    // read; the last reads `bytes`, which has that many.
    unsafe {
        assert!(checked_bytes(std::ptr::null(), 0).is_empty());
        assert!(checked_bytes(std::ptr::null(), 4096).is_empty());
        assert!(checked_bytes(bytes.as_ptr(), 0).is_empty());
        assert!(checked_bytes(bytes.as_ptr(), isize::MAX as usize + 1).is_empty());
        assert!(checked_bytes(bytes.as_ptr(), usize::MAX).is_empty());
        assert_eq!(checked_bytes(bytes.as_ptr(), bytes.len()), bytes);
    }
}

/// With the pack: a pipeline's blob goes to the pack, a later store reads it from there, an
/// entry in a file of its own is still read where the pack lacks it, and a store without the
/// pack reads the files alone (the pack's entry is made anew, the files' cache unbroken).
#[test]
fn the_pack_keeps_new_blobs_and_the_files_are_still_read() {
    let scratch = Scratch::new();
    let driver = Driver::default();
    // An entry of the files, written by a store without the pack.
    let files = disk(&scratch.0, A);
    assert!(!driver.request(&files, BLOB_A, false));
    driver.assert_calls(&[Call::Compiled]);
    await_persistence(&files, BLOB_A);
    drop(files);

    let packed = disk(&scratch.0, A).with_pack();
    assert!(packed.pack.is_some());
    assert!(packed.on_disk(PSO), "the file of its own is seen");
    assert!(!driver.request(&packed, BLOB_A, false));
    driver.assert_calls(&[Call::Accepted(BLOB_A)]);
    // A blob the host refuses is replaced: in the pack, the file left as it was.
    assert!(!driver.request(&packed, BLOB_B, false));
    driver.assert_calls(&[Call::Rejected(BLOB_A.to_vec()).map_ref(), Call::Compiled]);
    let pack = packed.pack.as_ref().unwrap();
    assert!(matches!(pack.flush_timeout(HANG_GUARD), Ok(true)));
    assert_eq!(pack.get(&pack_key(PSO)).as_deref(), Some(BLOB_B));
    assert_eq!(fs::read(entry(&packed)).unwrap(), [header(BLOB_A).as_slice(), BLOB_A].concat());
    drop(packed);

    let again = disk(&scratch.0, A).with_pack();
    assert!(!driver.request(&again, BLOB_B, false));
    driver.assert_calls(&[Call::Accepted(BLOB_B)]);
    drop(again);

    // Without the pack the file of its own is read, as before it.
    let files = disk(&scratch.0, A);
    assert!(!driver.request(&files, BLOB_A, false));
    driver.assert_calls(&[Call::Accepted(BLOB_A)]);
}

impl Call<Vec<u8>> {
    fn map_ref(&self) -> Call<&[u8]> {
        match self {
            Call::Accepted(blob) => Call::Accepted(blob.as_slice()),
            Call::Rejected(blob) => Call::Rejected(blob.as_slice()),
            Call::Compiled => Call::Compiled,
        }
    }
}

/// Made from its blob only: a pipeline with a blob on disk is created from it, one with
/// none, or while not idle, is passed over and never compiled, and a refused blob is
/// passed over too.
#[test]
fn cached_only_never_compiles() {
    let scratch = Scratch::new();
    let driver = Driver::default();
    let store = disk(&scratch.0, A);
    let mut limit = 1 << 20;
    let create = |store: &Store| {
        pipeline_in(
            Some(store),
            PSO,
            "graphics",
            |cached| match cached {
                Some(cached) if cached == BLOB_A => Ok(Arc::<[u8]>::from(cached)),
                Some(_) => Err(E_INVALIDARG.into()),
                None => panic!("compiled"),
            },
            |pso| Ok(pso.clone()),
        )
    };
    let made = cached_only(&mut limit, || true, || create(&store));
    assert_eq!(made.unwrap_err().code(), E_ABORT);
    assert_eq!(limit, 1 << 20, "nothing read");
    assert!(!driver.request(&store, BLOB_A, false));
    driver.assert_calls(&[Call::Compiled]);
    await_persistence(&store, BLOB_A);
    let made = cached_only(&mut limit, || false, || create(&store));
    assert_eq!(made.unwrap_err().code(), E_ABORT, "not idle");
    let made = cached_only(&mut limit, || true, || (create(&store), passed_over()));
    assert_eq!(&*made.0.unwrap(), BLOB_A);
    assert!(!made.1);
    assert_eq!(limit, (1 << 20) - BLOB_A.len());
    let mut small = BLOB_A.len() - 1;
    let made = cached_only(&mut small, || true, || create(&store));
    assert_eq!(made.unwrap_err().code(), E_ABORT, "past the bytes left");
    // A refused blob is passed over.
    let refusing = |store: &Store| {
        pipeline_in(Some(store), PSO, "graphics", |_| Err::<Arc<[u8]>, _>(E_INVALIDARG.into()), |pso| Ok(pso.clone()))
    };
    let made = cached_only(&mut limit, || true, || (refusing(&store), passed_over()));
    assert_eq!(made.0.unwrap_err().code(), E_ABORT);
    assert!(made.1);
}

/// #1343: an access violation outside our image on a thread inside a creation call (the
/// driver's compiler crashing under `CreatePipelineState`) names that call's title pipeline, while
/// the call runs and after it ended; a thread outside a call notes nothing.
#[test]
fn a_driver_fault_inside_a_creation_call_names_its_pipeline() {
    use windows_sys::Win32::Foundation::{EXCEPTION_ACCESS_VIOLATION, NTSTATUS};
    use windows_sys::Win32::System::Diagnostics::Debug::{CONTEXT, EXCEPTION_POINTERS, EXCEPTION_RECORD};
    const KEY: &str = "4bcf1876a1e6ad513b11de8b495e6abc";
    // SAFETY: plain data, zeroed; the handler only reads the record and this thread's cells.
    let fault = || unsafe {
        let mut record: EXCEPTION_RECORD = std::mem::zeroed();
        record.ExceptionCode = EXCEPTION_ACCESS_VIOLATION as NTSTATUS;
        record.NumberParameters = 2;
        record.ExceptionInformation[1] = 8;
        record.ExceptionAddress = 0x1000 as *mut std::ffi::c_void;
        let mut context: Box<CONTEXT> = Box::new(std::mem::zeroed());
        let mut pointers = EXCEPTION_POINTERS { ExceptionRecord: &mut record, ContextRecord: &mut *context };
        driver_fault_seen(&mut pointers)
    };
    // Outside a creation call: nothing.
    fault();
    assert!(!driver_faults(u64::MAX).iter().any(|f| f.thread == crate::host::thread_id()));
    let thread = crate::host::thread_id();
    {
        let _key = pipeline_key_while(KEY);
        let made = call("make", "faulted-blob");
        assert!(creating_pipelines().iter().any(|(k, what)| k == KEY && what.starts_with("faulted-blob")));
        fault();
        let running = driver_faults(0);
        let f = running.iter().find(|f| f.thread == thread).expect("the running call is named");
        assert_eq!((f.key.as_str(), f.when), (KEY, 0));
        drop(made);
    }
    let ended = driver_faults(u64::MAX);
    let f = ended.iter().find(|f| f.thread == thread && f.key == KEY).expect("the ended call is kept");
    assert!(f.when != 0 && f.name.starts_with("faulted-blob"), "{f:?}");
    assert!(!FAULT_THREADS.iter().any(|t| t.load(Relaxed) == thread), "its slot is freed when the call ends");
    // The key is forgotten with its scope: a later creation of ours on this thread names none.
    assert!(pipeline_key_now().is_empty());
}

#[test]
fn compile_lanes_read_a_number_and_nothing_else_limits() {
    assert_eq!(lanes_from(None), 0);
    assert_eq!(lanes_from(Some("")), 0);
    assert_eq!(lanes_from(Some("x")), 0);
    assert_eq!(lanes_from(Some("0")), 0);
    assert_eq!(lanes_from(Some(" 1 ")), 1);
    assert_eq!(lanes_from(Some("2")), 2);
}
