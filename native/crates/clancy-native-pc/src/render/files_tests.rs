//! What the engine, the storage queue and the slots see of the files' textures, with the card's own bytes read back.

use std::sync::atomic::AtomicBool;

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

use super::super::files_tiles::tests::{described, painted};
use super::super::testgpu::Gpu;
use super::*;

/// A name the books give a texture.
pub(in super::super) const NAME: u64 = HANDLE | 5;

/// What slots were told: which, in which turn, the first level and number of levels it shows (`None`: nothing), and whether more is coming.
type Said = (u32, u32, Option<(u32, u32)>, bool);

#[derive(Default)]
struct Slots {
    turns: Mutex<HashMap<u32, u32>>,
    said: Mutex<Vec<Said>>,
    left: Mutex<Vec<(u32, u32)>>,
    awaited: Mutex<Vec<(u32, u32)>>,
}

impl Shows for Slots {
    fn there(&self, slot: u32, turn: u32) -> bool {
        lock(&self.turns).get(&slot).is_none_or(|t| *t == turn)
    }
    fn arrived(&self, slot: u32, turn: u32, now: &dyn Fn() -> Seen) {
        let (what, coming) = match now() {
            Seen::Here { what, coming } => (what, coming),
            Seen::Coming => (None, true),
            Seen::Nothing => (None, false),
        };
        lock(&self.said).push((slot, turn, what.map(|t| (t.words[4], t.words[5])), coming));
    }
    fn left(&self, slot: u32, turn: u32) {
        lock(&self.left).push((slot, turn));
    }
    fn awaited(&self, slot: u32, turn: u32, now: &dyn Fn() -> bool) {
        if now() {
            lock(&self.awaited).push((slot, turn));
        }
    }
}

/// A texture of the files as the engine knows it, and what is really in it.
struct File {
    key: Key,
    layout: Layout,
    tiled: Vec<u8>,
    pieces: BTreeMap<(u32, u32), Vec<u8>>,
}

impl File {
    fn new(key: Key, seed: u32) -> File {
        let layout = tiles::layout(&key).expect("a layout");
        let (tiled, pieces) = painted(&layout, seed);
        File { key, layout, tiled, pieces }
    }
    fn range(&self, kind: Kind, first: u32, content: Option<u32>) -> Range {
        Range {
            kind,
            desc: self.key,
            first,
            cpu_read: false,
            shifted: false,
            content: content.map(|index| Content { path: 7, index }),
        }
    }
    /// The bytes of the levels from `first` up to `end` of a slice: from, to.
    fn levels(&self, first: u32, end: u32, slice: u32) -> (u64, u64) {
        (tiles::place(&self.layout, end - 1, slice).0, tiles::place(&self.layout, first, slice).1)
    }
}

struct Bench {
    gpu: Gpu,
    port: Arc<Files>,
    slots: Arc<Slots>,
}

impl Bench {
    fn new() -> Option<Bench> {
        let gpu = Gpu::get()?;
        let port = Files::new(&gpu.device).expect("the books");
        let slots = Arc::new(Slots::default());
        let weak: Weak<Slots> = Arc::downgrade(&slots);
        port.shown_by(weak);
        Some(Bench { gpu, port, slots })
    }

    /// The storage queue's part of a read: the bytes from `offset` on come in pieces, the last ones first, and one of them twice.
    fn read(&self, handle: u64, offset: u64, bytes: &[u8], ok: bool) {
        let at = self.port.read_into(handle, offset, bytes.len() as u64) as usize;
        self.land(at, bytes, ok);
    }

    fn land(&self, at: usize, bytes: &[u8], ok: bool) {
        let step = (bytes.len() / 5).max(1);
        let mut cuts: Vec<(usize, usize)> = (0..bytes.len()).step_by(step).map(|a| (a, (a + step).min(bytes.len()))).collect();
        cuts.reverse();
        let (from, to) = cuts[0];
        cuts.insert(1, (from.saturating_sub(step / 2), to));
        for (n, (from, to)) in cuts.into_iter().enumerate() {
            let Landing::Texture(memory, begins) = self.port.landing(at + from, to - from) else { panic!("the bytes at {from} have no place") };
            assert_eq!(begins, from);
            // SAFETY: memory of the read, whose request this is.
            unsafe { std::ptr::copy_nonoverlapping(bytes[from..].as_ptr(), (at + from) as *mut u8, to - from) };
            self.port.bytes_landed(&memory, begins, to - from, ok || n != 2);
        }
    }

    fn texture(&self, handle: u64) -> Option<Arc<Tex>> {
        self.port.books().get(handle)?.shown.clone()
    }

    /// The handle shows the file's levels from `first` on, every byte of them.
    fn holds(&self, handle: u64, file: &File, first: u32) {
        let tex = self.texture(handle).expect("a texture");
        assert_eq!(tex.held, first);
        for level in first..file.layout.desc.mips {
            let want: Vec<u8> = (0..tiles::slices(&file.layout)).flat_map(|s| file.pieces[&(level, s)].clone()).collect();
            assert!(self.port.card.read(&tex, &file.layout, level).expect("read back") == want, "level {level}");
        }
    }

    /// What slots were told since the last time, by slot.
    fn said(&self) -> Vec<Said> {
        let mut said = std::mem::take(&mut *lock(&self.slots.said));
        said.sort_unstable();
        said
    }

    fn quiet(&self) {
        assert_eq!(self.gpu.complaints(), Vec::<String>::new());
    }
}

/// The words of a view of all levels from `first` on.
fn view_from(first: u32) -> [u32; 10] {
    [0, 4, 0x1688, 0, first, u32::MAX, 0, 0, 0, 0]
}

#[test]
fn released_slots_share_a_batch_until_their_frame_is_due() {
    let mut leaving = Leaving::default();
    leaving.add(2, std::iter::empty());
    assert!(leaving.batches.is_empty());

    leaving.add(2, [(7, 1)].into_iter());
    leaving.add(2, [(9, 1), (7, 2)].into_iter());
    leaving.add(3, [(7, 3)].into_iter());
    assert_eq!(leaving.batches.len(), 2);
    let first = leaving.batches[0].1.as_ptr();
    assert!(leaving.due(1 + FRAMES).is_none());
    let mut due = leaving.due(2 + FRAMES).expect("released slots");
    let gone = due.next().expect("the first frame");
    assert!(due.next().is_none());
    assert_eq!(gone.as_ptr(), first);
    assert_eq!(gone, [(7, 1), (9, 1), (7, 2)]);

    // A release can arrive late. It must stay behind the earlier calls.
    leaving.add(5, [(8, 1)].into_iter());
    leaving.add(3, [(7, 4)].into_iter());
    assert!(leaving.due(4 + FRAMES).unwrap().flatten().eq([(7, 3)]));
    assert!(leaving.due(5 + FRAMES).unwrap().flatten().eq([(8, 1), (7, 4)]));
    assert!(leaving.due(6 + FRAMES).is_none());
}

#[test]
fn a_large_release_keeps_all_its_slots() {
    let mut leaving = Leaving::default();
    let limit = Leaving::BATCH as u32;
    leaving.add(0, (0..limit - 1).map(|slot| (slot, 1)));
    leaving.add(0, [(limit - 1, 1)].into_iter());
    leaving.add(0, [(limit, 1)].into_iter());
    leaving.add(0, (0..limit + 1).map(|slot| (slot, 2)));
    let sizes = leaving.batches.iter().map(|(_, batch)| batch.len());
    assert!(sizes.eq([Leaving::BATCH, 1, Leaving::BATCH + 1]));
    let gone = leaving.due(FRAMES).unwrap().flatten();
    assert!(gone.eq((1..=2).flat_map(|turn| (0..=limit).map(move |slot| (slot, turn)))));
}

#[test]
fn a_texture_is_shown_when_its_last_byte_is_there() {
    let Some(b) = Bench::new() else { return };
    let file = File::new(described(3, 512, 256, 1, 10, 98), 1);
    let (p, f) = (&b.port, &b.port);
    let handle = p.hand_out(&file.range(Kind::Whole, 2, None));
    assert!(is_handle(handle) && p.wants_reads(handle) && !p.reads_pending(handle));
    // Its view is written before anything is there.
    assert!(matches!(f.view(handle, 40, 3, Some(&view_from(2))), Seen::Nothing));
    let bytes = &file.tiled[..file.layout.bytes_from(2) as usize];
    let at = p.read_into(handle, 0, bytes.len() as u64) as usize;
    p.issued(handle);
    assert!(p.reads_pending(handle));
    // Requests elsewhere are none of ours, and one past the end goes nowhere.
    assert!(matches!(p.landing(at - 4096, 16), Landing::There) && matches!(p.landing(at + bytes.len() - 8, 16), Landing::Across));
    b.land(at, bytes, true);
    assert!(!p.reads_pending(handle) && matches!(p.landing(at, 16), Landing::There));
    assert!(matches!(f.view(handle, 41, 1, None), Seen::Coming));
    f.settle();
    // (The texture's first level is the file's third.)
    assert_eq!(b.said(), [(40, 3, Some((0, u32::MAX)), false), (41, 1, Some((0, u32::MAX)), false)]);
    b.holds(handle, &file, 2);
    let Seen::Here { what: Some(now), coming: false } = f.view(handle, 42, 1, Some(&[0, 4, 0x1688, 0, 3, 2, 0, 0, 0, 0])) else { panic!("it is there") };
    assert_eq!([0, 4, 5].map(|n| now.words[n]), [98, 1, 2]);
    println!("{}", f.line());
    b.quiet();
}

/// The engine asks for finer levels of a texture that lies in one place, and for fewer. What the card has already is not read again.
#[test]
fn a_texture_gets_finer_and_coarser_in_its_place() {
    let Some(b) = Bench::new() else { return };
    let file = File::new(described(3, 1024, 1024, 1, 11, 98), 2);
    let (p, f) = (&b.port, &b.port);
    let handle = p.hand_out(&file.range(Kind::InPlace, 4, Some(1)));
    b.read(handle, 0, &file.tiled[..file.layout.bytes_from(4) as usize], true);
    p.issued(handle);
    f.settle();
    b.holds(handle, &file, 4);
    // A view that asks for the finest has the finest there is.
    assert!(matches!(f.view(handle, 9, 1, Some(&view_from(1))), Seen::Here { what: Some(_), coming: false }));

    let (from, to) = file.levels(1, 4, 0);
    p.set_levels(handle, 1);
    assert!(p.wants_reads(handle));
    b.read(handle, from, &file.tiled[from as usize..to as usize], true);
    b.holds(handle, &file, 4);
    p.issued(handle);
    assert!(matches!(f.view(handle, 9, 1, Some(&view_from(1))), Seen::Here { what: Some(_), coming: true }));
    f.settle();
    b.holds(handle, &file, 1);
    let fine = b.texture(handle).expect("a texture");
    assert_eq!(b.said(), [(9, 1, Some((0, u32::MAX)), false)]);

    p.set_levels(handle, 5);
    p.issued(handle);
    f.settle();
    b.holds(handle, &file, 5);
    // The same levels again are on the card still, even for another handle.
    p.set_levels(handle, 1);
    assert!(!p.wants_reads(handle));
    p.not_read(to - from);
    p.issued(handle);
    f.settle();
    assert!(Arc::ptr_eq(&fine, &b.texture(handle).expect("a texture")));
    let other = p.hand_out(&file.range(Kind::Whole, 1, Some(1)));
    assert!(!p.wants_reads(other));
    p.issued(other);
    f.settle();
    assert!(Arc::ptr_eq(&fine, &b.texture(other).expect("a texture")));
    b.holds(other, &file, 1);

    // Both handles leave in the same frame. Neither slot is told early.
    assert!(matches!(f.view(other, 10, 2, None), Seen::Here { .. }));
    p.release(handle);
    p.release(other);
    assert!(matches!(f.view(handle, 9, 2, None), Seen::Nothing));
    (1..FRAMES).for_each(|_| f.frame());
    assert!(lock(&b.slots.left).is_empty());
    f.frame();
    assert_eq!(*lock(&b.slots.left), [(9, 1), (10, 2)]);
    drop(fine);
    let kept = f.books().store.kept_bytes;
    assert!(kept > 0);
    assert!(!f.books().store.trim(0).is_empty());
    f.settle();
    let (all, free) = f.card.memory();
    assert_eq!(all, free);
    println!("{}", f.line());
    b.quiet();
}

#[test]
fn reads_that_fail_leave_what_was_there() {
    let Some(b) = Bench::new() else { return };
    let file = File::new(described(3, 512, 512, 1, 10, 71), 3);
    let (p, f) = (&b.port, &b.port);
    let handle = p.hand_out(&file.range(Kind::InPlace, 3, None));
    b.read(handle, 0, &file.tiled[..file.layout.bytes_from(3) as usize], false);
    p.issued(handle);
    f.settle();
    assert!(b.texture(handle).is_none() && !p.reads_pending(handle));
    // The levels in front of those that never came are worth nothing by themselves ...
    let (from, to) = file.levels(2, 3, 0);
    p.set_levels(handle, 2);
    b.read(handle, from, &file.tiled[from as usize..to as usize], true);
    p.issued(handle);
    f.settle();
    assert!(b.texture(handle).is_none());
    // ... but a read of everything brings those too.
    p.set_levels(handle, 0);
    b.read(handle, 0, &file.tiled, true);
    p.issued(handle);
    f.settle();
    b.holds(handle, &file, 0);
    // And if one fails now, the picture stays.
    p.set_levels(handle, 2);
    p.issued(handle);
    p.set_levels(handle, 1);
    let (from, to) = file.levels(1, 2, 0);
    b.read(handle, from, &file.tiled[from as usize..to as usize], false);
    p.issued(handle);
    f.settle();
    b.holds(handle, &file, 2);
    b.quiet();
}

/// Slices are read one by one; some cubes are described as smaller ones when they have fewer levels; a volume's slices share their tiles.
#[test]
fn arrays_cubes_and_volumes_come_as_the_engine_reads_them() {
    let Some(b) = Bench::new() else { return };
    let (p, f) = (&b.port, &b.port);
    let array = File::new(described(3, 512, 512, 3, 10, 98), 4);
    let handle = p.hand_out(&array.range(Kind::InPlace, 3, None));
    let all = |first: u32, end: u32| {
        for slice in [2, 0, 1] {
            let (from, to) = array.levels(first, end, slice);
            b.read(handle, from, &array.tiled[from as usize..to as usize], true);
        }
    };
    all(3, 10);
    p.issued(handle);
    p.set_levels(handle, 1);
    all(1, 3);
    p.issued(handle);
    f.settle();
    b.holds(handle, &array, 1);

    let cube = File::new(described(3, 256, 256, 6, 9, 95), 5);
    let smaller = {
        let mut k = cube.key;
        (k[4], k[6], k[7]) = (64, 64, 6 | 7 << 16);
        File::new(k, 6)
    };
    let range = Range { shifted: true, ..cube.range(Kind::Whole, 2, None) };
    let handle = p.hand_out(&range);
    b.read(handle, 0, &smaller.tiled, true);
    p.issued(handle);
    f.settle();
    let tex = b.texture(handle).expect("a cube");
    for level in 0..7 {
        let want: Vec<u8> = (0..6).flat_map(|s| smaller.pieces[&(level, s)].clone()).collect();
        assert!(f.card.read(&tex, &cube.layout, level + 2).expect("read back") == want, "level {level} of the cube");
    }
    let Seen::Here { what: Some(t), .. } = f.view(handle, 5, 1, Some(&[0, 9, 0x1688, 0, 2, 7, 0, 0, 0, 0])) else { panic!("a cube's view") };
    assert_eq!([1, 4, 5].map(|n| t.words[n]), [9, 0, 7]);

    let volume = File::new(described(4, 64, 64, 32, 7, 28), 7);
    let handle = p.hand_out(&volume.range(Kind::Whole, 0, None));
    b.read(handle, 0, &volume.tiled, true);
    p.issued(handle);
    f.settle();
    b.holds(handle, &volume, 0);
    println!("{}", f.line());
    b.quiet();
}

/// Textures that come whole with their resource: the title's memory is free at once, its functions that look into the bytes are answered, and the
/// texture lives as long as something of the title's names it.
#[test]
fn a_loaded_texture_lives_as_long_as_something_names_it() {
    let Some(b) = Bench::new() else { return };
    let file = File::new(described(3, 256, 256, 1, 9, 99), 8);
    let (p, f) = (&b.port, &b.port);
    let load = || {
        let bytes = file.tiled.clone();
        let handle = p.hand_out_loaded(&Loaded { desc: file.key, memory: bytes.as_ptr() as usize, size: bytes.len() as u64, row_prefix_len: 4096 });
        drop(bytes);
        handle
    };
    let handle = load();
    assert!(p.is_loaded(handle) && matches!(f.view(handle, 70, 1, None), Seen::Coming));
    assert_eq!(p.memory_start(handle, 4096).as_deref(), Ok(&file.tiled[..4096]));
    f.settle();
    b.holds(handle, &file, 0);
    assert_eq!(b.said().len(), 1);
    let image = p.level_image(handle, 2).expect("an image");
    assert_eq!((image.width, image.height, image.row_bytes, image.rows), (64, 64, 256, 16));
    assert!(image.bytes[..] == file.pieces[&(2, 0)][..]);

    p.field_names(handle, true);
    let mut asked = file.key;
    asked[11] = 0;
    assert!(matches!(f.object_asked(handle, &asked), Asked::Given), "how it lies in memory may be left out");
    asked[8] = 98;
    assert!(matches!(f.object_asked(handle, &asked), Asked::Refused));
    assert!(p.level_image(handle, 2).is_none(), "the title may have written into its object");
    p.field_names(handle, false);
    assert!(p.is_loaded(handle));
    f.object_gone(handle);
    assert!(!p.is_loaded(handle) && f.now(handle, None, Duration::ZERO).is_none());
    // One that ends before the card has it comes to nothing, and nobody is told of it.
    let handle = load();
    assert!(matches!(f.view(handle, 71, 1, None), Seen::Coming));
    p.field_names(handle, false);
    f.settle();
    assert!(b.said().is_empty());
    assert_eq!(f.counts.stale.load(Relaxed), 0);
    println!("{}", f.line());
    b.quiet();
}

/// Work that reads a texture on its way waits for it, and nobody waits for one that is not.
/// A texture in the title's own memory: it is what lies there when somebody asks for it, and again whenever the title says that it wrote it.
#[test]
fn a_texture_in_the_titles_memory_follows_what_the_title_writes() {
    let Some(b) = Bench::new() else { return };
    let f = &b.port;
    let files: Vec<File> = (0..4).map(|n| File::new(described(3, 300, 200, 1, 9, 28), 70 + n)).collect();
    let mut memory = files[0].tiled.clone();
    let at = memory.as_ptr() as u64;
    let key = files[0].key;
    assert_eq!((f.known(at, &key), f.plain(0, &key)), (None, None));
    let handle = f.plain(at, &key).expect("a handle");
    assert_eq!((f.plain(at, &key), f.known(at, &key)), (Some(handle), Some(handle)), "one for all who ask");
    assert!(matches!(f.view(handle, 5, 1, Some(&view_from(0))), Seen::Coming));
    f.settle();
    b.holds(handle, &files[0], 0);
    assert_eq!(b.said(), [(5, 1, Some((0, u32::MAX)), false)]);
    // Written anew: whoever shows it is told to wait first, and the older one stays whole as long as somebody has it.
    let first = b.texture(handle).expect("the first");
    memory.copy_from_slice(&files[1].tiled);
    b.port.memory_written(at);
    assert_eq!(lock(&b.slots.awaited).drain(..).collect::<Vec<_>>(), [(5, 1)]);
    assert!(matches!(f.view(handle, 6, 1, None), Seen::Here { coming: true, .. }));
    // (And once more before that one is there.)
    memory.copy_from_slice(&files[2].tiled);
    b.port.memory_written(at);
    f.settle();
    b.holds(handle, &files[2], 0);
    let said = b.said();
    assert!(said.contains(&(5, 1, Some((0, u32::MAX)), false)) && said.iter().any(|s| s.0 == 6 && !s.3), "{said:?}");
    assert!(!Arc::ptr_eq(&first, &b.texture(handle).expect("another")));
    assert_eq!(f.counts.plain.load(Relaxed), 2, "nobody had begun to read the first of the two");
    // And once more while it is read already: that one comes behind it.
    memory.copy_from_slice(&files[1].tiled);
    b.port.memory_written(at);
    let load = lock(&f.loads.0).pop_front().expect("one on its way");
    f.lay(&load);
    memory.copy_from_slice(&files[2].tiled);
    b.port.memory_written(at);
    f.settle();
    b.holds(handle, &files[2], 0);
    assert_eq!(f.counts.plain.load(Relaxed), 4);
    b.said();
    // The same bytes again are no new texture, but whoever waits is told.
    let made = b.texture(handle).expect("the last");
    b.port.memory_written(at);
    f.settle();
    assert!(Arc::ptr_eq(&made, &b.texture(handle).expect("the same")) && b.said().iter().all(|s| !s.3 && s.0 >= 5));
    // A write nobody tells of is seen when it was there twice.
    memory.copy_from_slice(&files[3].tiled);
    f.look_over();
    f.settle();
    b.holds(handle, &files[2], 0);
    f.look_over();
    f.settle();
    b.holds(handle, &files[3], 0);
    assert_eq!(f.counts.unsaid.load(Relaxed), 1);
    // Its object goes: what is in the memory then is of no interest until somebody asks again.
    f.memory_left(at);
    memory.copy_from_slice(&files[0].tiled);
    for _ in 0..3 {
        f.look_over();
    }
    f.settle();
    b.holds(handle, &files[3], 0);
    assert_eq!(f.plain(at, &key), Some(handle));
    f.settle();
    b.holds(handle, &files[0], 0);
    // No slot shows it any more: it is forgotten after a while. Memory that cannot be read shows nothing, and nobody waits for it for ever.
    lock(&b.slots.turns).extend([(5, 2), (6, 2)]);
    f.look_over();
    f.frame.fetch_add(ALONE - 1, Relaxed);
    f.look_over();
    assert_eq!(f.known(at, &key), Some(handle));
    f.frame.fetch_add(1, Relaxed);
    f.look_over();
    assert_eq!(f.known(at, &key), None);
    b.said();
    let nowhere = f.plain(0x10000, &key).expect("a handle");
    assert!(matches!(f.view(nowhere, 9, 1, None), Seen::Coming));
    f.settle();
    assert_eq!(b.said(), [(9, 1, None, false)]);
    assert!(f.now(nowhere, None, Duration::from_millis(1)).is_none());
    assert!(b.gpu.complaints().is_empty());
}

/// What each slot heard last: the texture it shows, and whether it waits for another.
#[derive(Default)]
struct Last(Mutex<[(Option<ID3D12Resource>, bool); 6]>, AtomicU64);

impl Last {
    /// Somebody else has the slot for a while, as a thread that writes a view into it does.
    fn held_up(&self) {
        let n = self.1.fetch_add(1, Relaxed).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 52;
        if n < 512 {
            (0..n * 32).for_each(|_| std::hint::spin_loop());
        }
    }
}

impl Shows for Last {
    fn there(&self, _: u32, _: u32) -> bool {
        true
    }
    fn arrived(&self, slot: u32, _: u32, now: &dyn Fn() -> Seen) {
        self.held_up();
        let its = &mut lock(&self.0)[slot as usize];
        match now() {
            Seen::Here { what, coming } => *its = (what.map(|t| t.resource().clone()), coming),
            Seen::Coming => its.1 = true,
            Seen::Nothing => *its = (None, false),
        }
    }
    fn left(&self, _: u32, _: u32) {}
    fn awaited(&self, slot: u32, _: u32, now: &dyn Fn() -> bool) {
        self.held_up();
        let its = &mut lock(&self.0)[slot as usize];
        if now() {
            its.1 = true;
        }
    }
}

/// The title writes a texture again and again while threads bring it. Whenever it pauses, every slot shows what was written last and waits for nothing.
#[test]
fn the_last_word_is_the_last_write() {
    const SLOTS: u32 = 6;
    let Some(gpu) = Gpu::get() else { return };
    let files = Files::new(&gpu.device).expect("the books");
    let last = Arc::new(Last::default());
    let weak: Weak<Last> = Arc::downgrade(&last);
    files.shown_by(weak);
    let port = files.clone();
    let pictures: Vec<File> = (0..2).map(|n| File::new(described(3, 16, 16, 1, 1, 28), 90 + n)).collect();
    let memory = pictures[0].tiled.clone();
    let at = memory.as_ptr() as u64;
    let handle = files.plain(at, &pictures[0].key).expect("a handle");
    for slot in 0..SLOTS {
        files.view(handle, slot, 1, None);
    }
    let stop = AtomicBool::new(false);
    let mut wrong = Vec::new();
    std::thread::scope(|s| {
        for _ in 0..2 {
            s.spawn(|| {
                while !stop.load(Relaxed) {
                    let next = lock(&files.loads.0).pop_front();
                    match next {
                        Some(l) => files.lay(&l),
                        None => std::thread::yield_now(),
                    }
                }
            });
        }
        s.spawn(|| {
            let mut worker = Worker::default();
            while !stop.load(Relaxed) {
                worker.turn(&files.card, &mut |d| files.done(d));
                std::thread::yield_now();
            }
        });
        for n in 0..1500usize {
            for k in 0..1 + n % 4 {
                let new = &pictures[(n + k) % 2].tiled;
                // SAFETY: the test's own memory, which the threads only read through Windows.
                unsafe { std::ptr::copy_nonoverlapping(new.as_ptr(), at as *mut u8, new.len()) };
                port.memory_written(at);
                (0..(n * 7 + k * 13) % 40).for_each(|_| std::hint::spin_loop());
            }
            let right = || {
                let shown = files.books().get(handle).filter(|r| r.flying == 0).and_then(|r| r.shown.clone()).and_then(|t| t.there()).map(|t| t.resource.clone());
                shown.is_some() && lock(&last.0).iter().all(|(what, coming)| !coming && *what == shown)
            };
            let began = Instant::now();
            while !right() && began.elapsed() < Duration::from_millis(500) {
                std::thread::yield_now();
            }
            if !right() {
                wrong.push((n, lock(&last.0).iter().map(|l| l.1).collect::<Vec<_>>()));
                if wrong.len() == 8 {
                    break;
                }
            }
        }
        stop.store(true, Relaxed);
    });
    assert!(wrong.is_empty(), "rounds after which a slot still waited (true) or showed an older one: {wrong:?}");
    assert_eq!(gpu.complaints(), Vec::<String>::new());
}

#[test]
fn whoever_needs_a_texture_on_its_way_waits_for_it() {
    let Some(b) = Bench::new() else { return };
    let file = File::new(described(3, 1024, 512, 1, 11, 98), 9);
    let (p, f) = (&b.port, &b.port);
    let handle = p.hand_out(&file.range(Kind::Whole, 0, None));
    let began = Instant::now();
    assert!(f.now(handle, None, Duration::from_secs(5)).is_none() && began.elapsed() < Duration::from_secs(1));
    b.read(handle, 0, &file.tiled, true);
    p.issued(handle);
    std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(Duration::from_millis(20));
            f.settle();
        });
        assert!(f.now(handle, None, Duration::from_secs(5)).is_some());
    });
    assert!(f.now(handle, None, Duration::ZERO).is_some());
    b.quiet();
}

/// Many are to go to the card, and one of the last is what a slot stands still for: it is the first to come. The others come as well.
#[test]
fn what_is_waited_for_comes_before_the_rest() {
    let Some(b) = Bench::new() else { return };
    let file = File::new(described(3, 256, 256, 1, 9, 98), 3);
    let handles: Vec<u64> = (0..40).map(|_| b.port.hand_out(&file.range(Kind::Whole, 0, None))).collect();
    for (&handle, slot) in handles.iter().zip(0u32..) {
        b.read(handle, 0, &file.tiled, true);
        b.port.issued(handle);
        assert!(matches!(b.port.view(handle, slot, 1, None), Seen::Coming));
    }
    let shown = |slot: u32| lock(&b.slots.said).iter().any(|said| said.0 == slot);
    std::thread::scope(|s| {
        let one = s.spawn(|| b.port.wait(Duration::from_secs(5), &For::Slot(33), || shown(33)));
        let other = s.spawn(|| b.port.now(handles[37], None, Duration::from_secs(5)).is_some());
        std::thread::sleep(Duration::from_millis(30));
        b.port.settle();
        assert!(one.join().expect("he goes on") && other.join().expect("and he"));
    });
    let mut said: Vec<u32> = lock(&b.slots.said).iter().map(|s| s.0).collect();
    said[..2].sort_unstable();
    assert_eq!(said, [33, 37].into_iter().chain((0..40).filter(|n| ![33, 37].contains(n))).collect::<Vec<_>>());
    b.holds(handles[33], &file, 0);
    b.quiet();
}

/// A thread as high as the engine's workers has the processor of the one that brings textures and does not let go of it. Whoever waits for one gets it
/// all the same, and afterwards that thread stands where it did.
#[test]
fn whoever_waits_lends_his_rank_to_those_who_bring() {
    use std::sync::atomic::AtomicI32;

    use windows::Win32::System::Threading::{
        GetCurrentThread, GetThreadPriority, SetThreadAffinityMask, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL, THREAD_PRIORITY_HIGHEST,
        THREAD_PRIORITY_TIME_CRITICAL,
    };
    let Some(b) = Bench::new() else { return };
    let above = crate::engine::order::above_the_rest();
    let engines = if above == THREAD_PRIORITY_TIME_CRITICAL { THREAD_PRIORITY_HIGHEST } else { THREAD_PRIORITY_ABOVE_NORMAL };
    let file = File::new(described(3, 256, 256, 1, 9, 98), 3);
    let handle = b.port.hand_out(&file.range(Kind::Whole, 0, None));
    b.port.view(handle, 7, 1, None);
    let shown = || lock(&b.slots.said).iter().any(|said| said.0 == 7 && said.2.is_some());
    // SAFETY (all of them): the calling thread's own.
    let rank = || unsafe { GetThreadPriority(GetCurrentThread()) };
    let on_one = || unsafe { SetThreadAffinityMask(GetCurrentThread(), 2) };
    let (stop, brought, after) = (AtomicBool::new(false), AtomicI32::new(i32::MIN), AtomicI32::new(i32::MIN));
    std::thread::scope(|s| {
        s.spawn(|| {
            on_one();
            b.port.ranks.join();
            let mut worker = Worker::default();
            while !stop.load(Relaxed) {
                worker.turn(&b.port.card, &mut |d| {
                    brought.store(rank(), Relaxed);
                    b.port.done(d);
                });
                worker.wait(&b.port.card);
            }
            after.store(rank(), Relaxed);
        });
        s.spawn(|| {
            on_one();
            // SAFETY: as above.
            let _ = unsafe { SetThreadPriority(GetCurrentThread(), engines) };
            while !stop.load(Relaxed) {
                std::hint::spin_loop();
            }
        });
        let waits = s.spawn(|| b.port.wait(Duration::from_secs(2), &For::Slot(7), shown));
        std::thread::sleep(Duration::from_millis(30));
        let began = Instant::now();
        b.read(handle, 0, &file.tiled, true);
        b.port.issued(handle);
        let came = waits.join();
        println!("it came after {:.1} ms", began.elapsed().as_secs_f64() * 1000.0);
        stop.store(true, Relaxed);
        b.port.card.wake();
        assert!(came.expect("he goes on"));
    });
    assert_eq!((brought.load(Relaxed), after.load(Relaxed)), (above.0, 0));
    b.holds(handle, &file, 0);
    b.quiet();
}

#[test]
fn landed_pieces_are_counted_once() {
    let mut l = Landed::default();
    for (from, to, all) in [(10, 20, 10), (30, 40, 20), (15, 32, 30), (0, 10, 40), (0, 40, 40), (50, 60, 50), (40, 50, 60)] {
        l.add(from, to);
        assert_eq!(l.bytes, all, "after {from}..{to}");
    }
    assert_eq!(l.pieces, BTreeMap::from([(0, 60)]));
}

#[test]
fn blocks_of_memory_are_used_again() {
    let all = Arc::new(Blocks::default());
    let at = {
        let b = all.take(5000);
        // SAFETY: as many bytes as were asked for.
        unsafe { std::ptr::write_bytes(b.at as *mut u8, 7, 5000) };
        b.at
    };
    assert_eq!((all.take(8192).at, lock(&all.0).1), (at, 0));
    let other = all.take(1);
    assert_ne!(other.at, at);
    drop(other);
    assert_eq!(lock(&all.0).1, 8192 + 4096);
}

#[test]
fn a_large_card_keeps_more_of_itself_free() {
    const MIB: u64 = 1 << 20;
    // Below 12 GiB the reserve scales proportionally down to MIN_RESERVE so 8 GB cards keep textures in VRAM.
    assert_eq!(reserve(0), MIN_RESERVE);
    assert_eq!(reserve(4096 * MIB), MIN_RESERVE);
    assert_eq!(reserve(6848 * MIB) / MIB, 570);
    assert_eq!(reserve(7100 * MIB) / MIB, 591);
    assert_eq!(reserve(11_000 * MIB) / MIB, 916);
    // Cards of 12 and 16 GB stay at a gigabyte; larger ones grow by a third above 12 GiB.
    assert_eq!(reserve(12_288 * MIB), RESERVE);
    assert_eq!(reserve(15_200 * MIB), RESERVE);
    assert_eq!(reserve(22_300 * MIB) / MIB, 3337);
    assert_eq!(reserve(30_700 * MIB) / MIB, 6137);
}

/// A texture evicted from the card is copied into GPU-visible system memory by the copy queue and comes back without storage reads.
#[test]
fn a_kept_texture_comes_back_from_gpu_visible_memory_without_a_read() {
    let Some(b) = Bench::new() else { return };
    let file = File::new(described(3, 256, 256, 1, 9, 98), 11);
    let (p, f) = (&b.port, &b.port);
    let host_allowed = f.books().store.host.allowed();
    if host_allowed < file.layout.size {
        println!("skipped: host cache budget is {host_allowed} bytes");
        return;
    }
    let range = file.range(Kind::Whole, 0, Some(1));
    let first = p.hand_out(&range);
    b.read(first, 0, &file.tiled, true);
    p.issued(first);
    f.settle();
    b.holds(first, &file, 0);
    // While it lies in VRAM there is no snapshot of it in system memory.
    assert!(f.books().store.host.entries.is_empty(), "nothing captured at load time");
    let reads_before = f.counts.reads.load(Relaxed);
    let restores_before = f.counts.host_restores.load(Relaxed);
    // Drop it from the card's kept cache: its rows are copied to a RAM snapshot by the copy queue.
    p.release(first);
    f.frame();
    let evicted = f.books().store.trim(0);
    assert_eq!(evicted.len(), 1);
    let captures = {
        let mut books = f.books();
        let allowed = books.store.host.allowed();
        let mut released = Vec::new();
        let chosen = f.take_evicted(&mut books, evicted, allowed, true, &mut released);
        books.store.host.publish();
        drop(released);
        chosen
    };
    assert_eq!(captures.len(), 1, "captured on eviction");
    for capture in f.captures(captures) {
        f.card.send_capture(capture);
    }
    f.settle();
    assert!(b.texture(first).is_none());
    {
        let books = f.books();
        assert_eq!(books.store.host.entries.len(), 1, "captured once");
        let snap = &books.store.host.entries.values().next().expect("one entry").snap;
        assert_eq!(snap.pieces.len() as u32, file.layout.desc.mips);
        assert_eq!(snap.bytes, file.pieces.values().map(|p| p.len() as u64).sum::<u64>());
    }
    // Ask for the same file texture again: no read, one direct copy-queue restore.
    let second = p.hand_out(&range);
    assert!(!p.wants_reads(second), "the snapshot answers the read");
    p.issued(second);
    f.settle();
    assert_eq!(f.counts.reads.load(Relaxed), reads_before, "no storage reads");
    assert_eq!(f.counts.host_restores.load(Relaxed), restores_before + 1);
    assert_eq!(f.counts.host_errors.load(Relaxed), 0);
    b.holds(second, &file, 0);
    // The entry stays as a duplicate until its TTL, without being renewed by use in VRAM.
    {
        let books = f.books();
        assert_eq!(books.store.host.entries.len(), 1);
        let entry = books.store.host.entries.values().next().expect("one entry");
        assert!(entry.resident);
        assert!(books.store.host.resident_bytes > 0);
    }
    println!("{}", f.line());
    b.quiet();
}

/// Cache admission stays conservative (`< reserve * 3 / 4`) to avoid saturating PCIe with steady-state eviction captures.
#[test]
fn cache_pressure_threshold_separates_8_and_11_gib_runs() {
    const MIB: u64 = 1 << 20;
    // 8 GiB DXGI budget (6848 MiB): reserve is 570 MiB, threshold is 3/4 of it (~427 MiB).
    assert!(under_pressure(6848 * MIB, (6848 - 427) * MIB));
    assert!(!under_pressure(6848 * MIB, (6848 - 428) * MIB));
    // 8 GiB raw: reserve is 682 MiB, threshold is 3/4 of it (~511 MiB).
    assert!(under_pressure(8192 * MIB, (8192 - 500) * MIB));
    assert!(!under_pressure(8192 * MIB, 7204 * MIB));
    // 11 GiB budget: reserve is 917 MiB, threshold is 3/4 of it (~687 MiB).
    assert!(!under_pressure(11006 * MIB, 10085 * MIB));
    assert!(!under_pressure(11006 * MIB, 10134 * MIB));
    assert!(under_pressure(11006 * MIB, (11006 - 680) * MIB));
    // 16 GiB: reserve grows (1365 MiB), threshold is 3/4 of it (~1024 MiB).
    assert!(!under_pressure(16384 * MIB, (16384 - 1500) * MIB));
    assert!(under_pressure(16384 * MIB, (16384 - 900) * MIB));
}

/// The TTL is idle time from eviction; duplicate resident snapshots expire at 30s while non-resident ones survive until 90s.
#[test]
fn host_cache_expires_without_a_new_eviction_and_refreshes_on_one() {
    let mut c = HostCache::default();
    c.allowed = 1000;
    let name = Name { path: 1, index: 2, first: 0 };
    let key = [0u32; 14];
    let snap = |bytes| HostSnapshot { pieces: Vec::new(), bytes };
    let mut released = Vec::new();
    c.insert(name, key, snap(100), 10, &mut released);
    // A restore does not renew the TTL, and marks the duplicate resident (30s TTL).
    assert!(c.find(name, &key).is_some());
    c.found(name, &key, 100);
    assert_eq!((c.resident_bytes, c.resident_peak), (100, 100));
    c.expire(39, &mut released);
    assert_eq!(c.entries.len(), 1);
    c.expire(40, &mut released);
    assert!(c.entries.is_empty());
    assert_eq!((c.expired, c.expired_bytes, c.resident_bytes), (1, 100, 0));
    assert_eq!(released.len(), 1);
    c.missed(name, &key);
    assert_eq!(c.expired_asked, 1);
    c.missed(name, &key);
    assert_eq!(c.expired_asked, 1, "counted once");
    // Non-resident evicted snapshot survives past 30s and expires at 90s unless refreshed.
    released.clear();
    c.insert(name, key, snap(100), 100, &mut released);
    c.expire(150, &mut released);
    assert_eq!(c.entries.len(), 1, "non-resident survives past 30s");
    assert!(c.refresh(name, &key, 160, &mut released));
    assert_eq!((c.refresh, c.entries.len(), c.captures), (1, 1, 2));
    c.expire(249, &mut released);
    assert_eq!(c.entries.len(), 1);
    c.expire(250, &mut released);
    assert!(c.entries.is_empty());
    // Evicted again after the TTL: the old snapshot is dropped and a new one is captured.
    released.clear();
    c.insert(name, key, snap(100), 300, &mut released);
    assert!(!c.refresh(name, &key, 390, &mut released));
    assert!(c.entries.is_empty());
    assert_eq!((c.expired, released.len()), (3, 1));
    // Over budget: the least recently evicted snapshot goes first.
    released.clear();
    let other = Name { path: 3, index: 4, first: 0 };
    c.insert(name, key, snap(100), 500, &mut released);
    c.insert(other, key, snap(100), 501, &mut released);
    c.allowed = 100;
    c.trim(&mut released);
    assert_eq!((c.entries.len(), c.capacity_evicted, released.len()), (1, 1, 1));
    assert!(c.entries.contains_key(&(other, key)));
    assert_eq!(c.line().contains("duplicate resident"), true);
}

/// A delayed copy of a texture whose snapshot was refreshed later must not rewind its TTL.
#[test]
fn host_cache_delayed_capture_does_not_rewind_ttl() {
    let mut c = HostCache::default();
    c.allowed = 1000;
    let name = Name { path: 1, index: 2, first: 0 };
    let key = [0u32; 14];
    let mut released = Vec::new();
    c.insert(name, key, HostSnapshot { pieces: Vec::new(), bytes: 100 }, 10, &mut released);
    assert!(c.refresh(name, &key, 20, &mut released));
    // A capture from the eviction at tick 10 finishes late.
    c.insert(name, key, HostSnapshot { pieces: Vec::new(), bytes: 100 }, 10, &mut released);
    c.expire(109, &mut released);
    assert_eq!(c.entries.len(), 1, "the refreshed TTL stays at tick 20");
    c.expire(110, &mut released);
    assert!(c.entries.is_empty());
}

/// A newer snapshot replaces an older one for the same name and key.
#[test]
fn host_cache_newer_capture_replaces_older() {
    let mut c = HostCache::default();
    c.allowed = 1000;
    let name = Name { path: 1, index: 2, first: 0 };
    let key = [0u32; 14];
    let mut released = Vec::new();
    c.insert(name, key, HostSnapshot { pieces: Vec::new(), bytes: 100 }, 10, &mut released);
    c.insert(name, key, HostSnapshot { pieces: Vec::new(), bytes: 100 }, 20, &mut released);
    assert_eq!(released.len(), 1);
    assert_eq!(c.expired, 0);
    c.expire(109, &mut released);
    assert_eq!(c.entries.len(), 1, "replaced snapshot has the newer tick");
    c.expire(110, &mut released);
    assert!(c.entries.is_empty());
    assert_eq!(c.expired, 1);
}

fn p_release_evict(f: &Files, handle: u64) {
    f.release(handle);
    f.frame();
    let evicted = f.books().store.trim(0);
    let captures = {
        let mut books = f.books();
        let allowed = books.store.host.allowed();
        let mut released = Vec::new();
        let chosen = f.take_evicted(&mut books, evicted, allowed, true, &mut released);
        books.store.host.publish();
        drop(released);
        chosen
    };
    assert!(captures.is_empty());
    for capture in f.captures(captures) {
        f.card.send_capture(capture);
    }
}

/// Expiry follows the tick when the texture left VRAM, not the order in which delayed captures completed.
#[test]
fn host_cache_expiry_follows_eviction_tick_not_completion_order() {
    let mut c = HostCache::default();
    c.allowed = 1000;
    let first = Name { path: 1, index: 2, first: 0 };
    let second = Name { path: 3, index: 4, first: 0 };
    let key = [0u32; 14];
    let mut released = Vec::new();
    // The second one left VRAM earlier, but its copy completed later.
    c.insert(first, key, HostSnapshot { pieces: Vec::new(), bytes: 100 }, 100, &mut released);
    c.insert(second, key, HostSnapshot { pieces: Vec::new(), bytes: 100 }, 50, &mut released);
    c.mark_resident(first, &key);
    c.mark_resident(first, &key);
    assert_eq!((c.resident_bytes, c.resident_peak), (100, 100));
    c.expire(115, &mut released);
    assert!(c.entries.contains_key(&(first, key)));
    assert!(c.entries.contains_key(&(second, key)), "non-resident survives 65s");
    c.expire(130, &mut released);
    assert!(!c.entries.contains_key(&(first, key)), "resident duplicate expires at 30s");
    assert!(c.entries.contains_key(&(second, key)), "non-resident survives 80s");
    c.expire(140, &mut released);
    assert!(!c.entries.contains_key(&(second, key)), "non-resident expires at 90s");
    assert_eq!(c.expired, 2);
    c.clear_resident(first, &key);
    assert_eq!(c.resident_bytes, 0);
}

/// A restored texture released before the worker has made it on the card is not left in the kept books with zero bytes.
#[test]
fn a_restored_texture_released_before_it_is_made_is_not_kept() {
    let Some(b) = Bench::new() else { return };
    let file = File::new(described(3, 256, 256, 1, 9, 98), 13);
    let (p, f) = (&b.port, &b.port);
    let host_allowed = f.books().store.host.allowed();
    if host_allowed < file.layout.size {
        println!("skipped: host cache budget is {host_allowed} bytes");
        return;
    }
    let range = file.range(Kind::Whole, 0, Some(3));
    let first = p.hand_out(&range);
    b.read(first, 0, &file.tiled, true);
    p.issued(first);
    f.settle();
    b.holds(first, &file, 0);
    p.release(first);
    f.frame();
    let evicted = f.books().store.trim(0);
    assert_eq!(evicted.len(), 1);
    let captures = {
        let mut books = f.books();
        let allowed = books.store.host.allowed();
        let mut released = Vec::new();
        let chosen = f.take_evicted(&mut books, evicted, allowed, true, &mut released);
        books.store.host.publish();
        drop(released);
        chosen
    };
    for capture in f.captures(captures) {
        f.card.send_capture(capture);
    }
    f.settle();
    let second = p.hand_out(&range);
    assert!(!p.wants_reads(second));
    p.issued(second);
    // The restore was sent to the worker, but it has not made the texture yet: release the handle now.
    p.release(second);
    f.frame();
    f.settle();
    let books = f.books();
    assert!(books.store.named.is_empty(), "a zero-byte kept entry was left behind");
    assert_eq!(books.store.kept_bytes, 0);
    assert_eq!(books.store.host.resident_bytes, 0);
    drop(books);
    b.quiet();
}

/// With the host cache switched off no snapshot chunk is allocated or filled.
#[test]
fn zero_host_budget_never_allocates_snapshots() {
    let Some(b) = Bench::new() else { return };
    let f = &b.port;
    f.host_limit.store(0, Relaxed);
    f.books().store.host.allowed = 0;
    f.card.snapshot_set_limit(0);
    let file = File::new(described(3, 256, 256, 1, 9, 98), 12);
    let handle = f.hand_out(&file.range(Kind::Whole, 0, Some(2)));
    b.read(handle, 0, &file.tiled, true);
    f.issued(handle);
    f.settle();
    b.holds(handle, &file, 0);
    assert!(f.books().store.host.entries.is_empty());
    assert_eq!(f.card.snapshot_stats(), (0, 0));
    p_release_evict(f, handle);
    f.settle();
    assert!(f.books().store.host.entries.is_empty());
    assert_eq!(f.card.snapshot_stats(), (0, 0));
    b.quiet();
}

/// What a handle had comes out of the books whole, so that nobody lets go of it while they are locked.
#[test]
fn a_texture_nothing_names_is_let_go_of_outside_the_books() {
    let Some(b) = Bench::new() else { return };
    let f = &b.port;
    let file = File::new(described(3, 128, 128, 1, 8, 98), 62);
    let l = Loaded { desc: file.key, memory: file.tiled.as_ptr() as usize, size: file.tiled.len() as u64, row_prefix_len: 64 };
    let handle = f.hand_out_loaded(&l);
    f.settle();
    let mut books = f.books();
    let tex = books.get(handle).and_then(|r| r.shown.clone()).expect("a texture");
    assert!(f.unnamed(&mut books, handle).is_none(), "nobody has said anything of it yet");
    books.get(handle).and_then(|r| r.loaded.as_mut()).expect("a loaded one").told = true;
    let gone = f.unnamed(&mut books, handle).expect("what it had");
    assert!(books.get(handle).is_none());
    drop(books);
    let held = Arc::strong_count(&tex);
    drop(gone);
    assert!(Arc::strong_count(&tex) < held);
    assert!(f.unnamed(&mut f.books(), handle).is_none());
    b.quiet();
}

/// A frame asks for the books only when slots are due to leave.
#[test]
fn a_frame_in_which_nothing_leaves_does_without_the_books() {
    let Some(b) = Bench::new() else { return };
    let f = &b.port;
    std::thread::scope(|s| {
        let books = f.books();
        let frames = s.spawn(|| (0..100).for_each(|_| f.frame()));
        let began = Instant::now();
        while !frames.is_finished() && began.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let free = frames.is_finished();
        drop(books);
        assert!(free, "a frame waited for the books");
    });
    let mut books = f.books();
    let now = f.frame.load(Relaxed);
    books.leaving.add(now, [(1, 1)].into_iter());
    assert_eq!(f.first_left.load(Relaxed), now);
    drop(books);
    (0..FRAMES).for_each(|_| f.frame());
    assert_eq!(f.first_left.load(Relaxed), u64::MAX, "it left in the frame it was due in");
}
