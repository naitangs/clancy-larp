//! Constants the card cannot take where they lie, copied once (`docs/PC_RENDER.md`, "Constants").
//!
//! Blocks of constants in the game's files begin on 16 bytes, which was enough for the console; a card of a PC takes them from multiples of
//! 256 only. They lie in memory of the card, which the processor reads a thousand times slower than its own, and change seldom: a copy
//! serves every list until the memory behind it is written again ([`Space::stamp`]).

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard};

use super::fast::Map;
use super::space::Space;
use super::views::Mapped;

const SHARDS: usize = 64;
/// Frames without use after which a copy goes. (No list in flight is that old.)
const IDLE: u64 = 600;
/// Memory is taken in pieces of this.
const CHUNK: u64 = 4 << 20;
/// Smallest block alignment and buddy order: 256 bytes.
const MIN_ORDER: u32 = 8;
/// Number of power-of-two size classes from 256 B up to `CHUNK` (4 MiB).
const ORDERS: usize = (CHUNK.trailing_zeros() - MIN_ORDER) as usize + 1;
/// How much of a copy is compared when one is looked at again.
const LOOK: usize = 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct SlabBlock {
    chunk: usize,
    at: u32,
}

/// Power-of-two buddy allocator over fixed `CHUNK`-sized slabs so freed constant
/// copies can split for smaller requests and coalesce back into larger ones.
struct BuddyPool {
    free: [BTreeSet<SlabBlock>; ORDERS],
}

impl Default for BuddyPool {
    fn default() -> Self {
        Self { free: std::array::from_fn(|_| BTreeSet::new()) }
    }
}

impl BuddyPool {
    fn order_for(size: u32) -> Option<usize> {
        let rounded = size.max(1 << MIN_ORDER).checked_next_power_of_two()?;
        let order = (rounded.trailing_zeros() - MIN_ORDER) as usize;
        (order < ORDERS).then_some(order)
    }

    fn add_chunk(&mut self, chunk: usize) {
        self.free[ORDERS - 1].insert(SlabBlock { chunk, at: 0 });
    }

    fn take(&mut self, size: u32) -> Option<SlabBlock> {
        let need = Self::order_for(size)?;
        let from = (need..ORDERS).find(|&o| !self.free[o].is_empty())?;
        let block = self.free[from].pop_first()?;
        for cur in (need..from).rev() {
            let buddy_at = block.at + (1u32 << (MIN_ORDER + cur as u32));
            self.free[cur].insert(SlabBlock { chunk: block.chunk, at: buddy_at });
        }
        Some(block)
    }

    fn give_back(&mut self, mut block: SlabBlock, size: u32) {
        let Some(mut order) = Self::order_for(size) else { return };
        while order + 1 < ORDERS {
            let buddy = SlabBlock { chunk: block.chunk, at: block.at ^ (1u32 << (MIN_ORDER + order as u32)) };
            if !self.free[order].remove(&buddy) {
                break;
            }
            block.at = block.at.min(buddy.at);
            order += 1;
        }
        self.free[order].insert(block);
    }
}

#[derive(Clone, Copy)]
struct Place {
    va: u64,
    short: u64,
    cpu: usize,
    slab: SlabBlock,
}

struct Copy {
    at: Place,
    room: u32,
    stamp: u64,
    used: u64,
}

#[derive(Default)]
struct Rooms {
    pool: BuddyPool,
    chunks: Vec<Mapped>,
}

/// Keep each request counter alongside its own lock. Recording threads
/// working on different shards used to write the same counter on every lookup.
#[derive(Default)]
#[repr(align(64))]
struct Shard {
    copies: Mutex<Map<(u64, u32), Copy>>,
    asked: AtomicU64,
}

impl Shard {
    fn request(&self) -> MutexGuard<'_, Map<(u64, u32), Copy>> {
        let copies = locked(&self.copies);
        // This lock serializes all writers. The log can still read without taking any shard locks.
        self.asked.store(self.asked.load(Relaxed).wrapping_add(1), Relaxed);
        copies
    }
}

/// A live report can straddle concurrent requests. After the workers finish, every request counts exactly once.
fn requests(shards: &[Shard]) -> u64 {
    shards.iter().fold(0u64, |total, shard| total.wrapping_add(shard.asked.load(Relaxed)))
}

pub(crate) struct Kept {
    space: Arc<Space>,
    shards: [Shard; SHARDS],
    rooms: Mutex<Rooms>,
    frame: AtomicU64,
    /// Copies made, refreshed, retired, checked and found stale despite no recorded write.
    made: AtomicU64,
    again: AtomicU64,
    gone: AtomicU64,
    looked: AtomicU64,
    stale: AtomicU64,
}

// SAFETY: the places are addresses in memory that is mapped for good; everything else is behind locks or atomic.
unsafe impl Send for Kept {}
// SAFETY: as above.
unsafe impl Sync for Kept {}

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The room a copy of `size` bytes takes.
fn room(size: u32) -> u32 {
    size.max(1).next_multiple_of(256).next_power_of_two()
}

impl Kept {
    pub(crate) fn new(space: Arc<Space>) -> Kept {
        let n = || AtomicU64::new(0);
        Kept {
            space,
            shards: std::array::from_fn(|_| Shard::default()),
            rooms: Mutex::default(),
            frame: n(),
            made: n(),
            again: n(),
            gone: n(),
            looked: n(),
            stale: n(),
        }
    }

    fn shard(&self, address: u64) -> usize {
        ((address >> 4).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 58) as usize % SHARDS
    }

    fn place(&self, room: u32) -> Option<Place> {
        let mut r = locked(&self.rooms);
        let slab = match r.pool.take(room) {
            Some(block) => block,
            None => {
                BuddyPool::order_for(room)?;
                let chunk = self.space.near(CHUNK).ok()?;
                let index = r.chunks.len();
                r.chunks.push(chunk);
                r.pool.add_chunk(index);
                r.pool.take(room)?
            }
        };
        let chunk = r.chunks.get(slab.chunk)?;
        let at = u64::from(slab.at);
        Some(Place { va: chunk.va + at, short: chunk.short + at, cpu: chunk.cpu + slab.at as usize, slab })
    }

    /// The card's address of a copy of the constants at a title address, a multiple of 256, and its short one. `None`: nobody sees when their
    /// memory is written, or there is none.
    ///
    /// # Safety
    /// Nobody writes the bytes meanwhile: they are constants a draw is about to use.
    pub(crate) unsafe fn get(&self, address: u64, size: u32) -> Option<(u64, u64)> {
        // (Asked before the bytes are read: what is written meanwhile makes the copy one to be made again.)
        let stamp = self.space.stamp(address, u64::from(size))?;
        let now = self.frame.load(Relaxed);
        let mut shard = self.shards[self.shard(address)].request();
        if let Some(c) = shard.get_mut(&(address, size)) {
            c.used = now;
            if c.stamp != stamp {
                // The engine does not write what a list in flight reads: so none reads the copy of it either.
                // SAFETY: the caller's; the room is as long.
                if !unsafe { self.space.read(address, c.at.cpu as *mut u8, u64::from(size)) } {
                    return None;
                }
                c.stamp = stamp;
                self.again.fetch_add(1, Relaxed);
            }
            return Some((c.at.va, c.at.short));
        }
        let room = room(size);
        let at = self.place(room)?;
        // SAFETY: as above.
        if !unsafe { self.space.read(address, at.cpu as *mut u8, u64::from(size)) } {
            locked(&self.rooms).pool.give_back(at.slab, room);
            return None;
        }
        shard.insert((address, size), Copy { at, room, stamp, used: now });
        self.made.fetch_add(1, Relaxed);
        Some((at.va, at.short))
    }

    /// A frame ended: some copies nobody uses any more go, and one is looked at again.
    pub(crate) fn frame(&self) {
        let now = self.frame.fetch_add(1, Relaxed) + 1;
        let mut shard = locked(&self.shards[now as usize % SHARDS].copies);
        let mut gone = Vec::new();
        shard.retain(|_, c| {
            let stays = c.used + IDLE > now;
            if !stays {
                gone.push((c.room, c.at));
            }
            stays
        });
        if !shard.is_empty() {
            let which = now as usize / SHARDS % shard.len();
            if let Some((&(address, size), c)) = shard.iter_mut().nth(which) {
                self.look(address, size, c);
            }
        }
        drop(shard);
        if !gone.is_empty() {
            self.gone.fetch_add(gone.len() as u64, Relaxed);
            let mut r = locked(&self.rooms);
            for (room, at) in gone {
                r.pool.give_back(at.slab, room);
            }
        }
    }

    fn look(&self, address: u64, size: u32, c: &mut Copy) {
        let (mut there, mut here) = ([0u8; LOOK], [0u8; LOOK]);
        let n = LOOK.min(size as usize);
        // SAFETY: the memory behind the address is mapped while it has a stamp; the copy's is for good.
        unsafe {
            if self.space.stamp(address, u64::from(size)) != Some(c.stamp) || !self.space.read(address, there.as_mut_ptr(), n as u64) {
                return;
            }
            std::ptr::copy_nonoverlapping(c.at.cpu as *const u8, here.as_mut_ptr(), n);
        }
        self.looked.fetch_add(1, Relaxed);
        if there[..n] != here[..n] && self.space.stamp(address, u64::from(size)) == Some(c.stamp) {
            if self.stale.fetch_add(1, Relaxed) < 24 {
                let i = (0..n / 4).find(|i| there[4 * i..4 * i + 4] != here[4 * i..4 * i + 4]).unwrap_or(0);
                let word = |of: &[u8]| u32::from_le_bytes([of[4 * i], of[4 * i + 1], of[4 * i + 2], of[4 * i + 3]]);
                tracing::info!(
                    "PC renderer: kept constants are old: {size} bytes at {address:#x}, word {i}: {:08x} was {:08x}",
                    word(&there),
                    word(&here)
                );
            }
            // (Made again at its next use.)
            c.stamp = u64::MAX;
        }
    }

    /// Made, made again, and stale.
    #[cfg(test)]
    pub(crate) fn numbers(&self) -> (u64, u64, u64) {
        (self.made.load(Relaxed), self.again.load(Relaxed), self.stale.load(Relaxed))
    }

    pub(crate) fn line(&self) -> String {
        let n = |v: &AtomicU64| v.load(Relaxed);
        let asked = requests(&self.shards);
        let r = locked(&self.rooms);
        format!(
            "constants off 256 bytes: {} copies made, {} made again, {} gone, asked for {} times; {} MiB; {} looked at again, {} not the same though nobody wrote them",
            n(&self.made),
            n(&self.again),
            n(&self.gone),
            asked,
            r.chunks.len() as u64 * CHUNK >> 20,
            n(&self.looked),
            n(&self.stale)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::testgpu::Gpu;

    /// In a long game all second addresses are given to somebody. The constants that get none are copied, and the copies need low addresses too:
    /// without any they were read back from the card for every draw.
    #[test]
    fn there_is_room_for_copies_when_no_second_address_is_left() {
        let Some(gpu) = Gpu::get() else { return };
        let space = Arc::new(Space::new(&gpu.device).expect("the space"));
        let kept = Kept::new(space.clone());
        let (from, each, count) = (7u64 << 30, 65536u64, 150u32);
        space.hold(from, each * u64::from(count)).expect("held");
        let bytes: Vec<u32> = (0..count).flat_map(|n| vec![n; each as usize / 4]).collect();
        // SAFETY: our own words.
        unsafe { space.write(from, bytes.as_ptr().cast(), each * u64::from(count)) }.expect("written");
        assert!(space.short(from, 256).is_some());
        space.none_left();
        assert!(space.short(from, 256).is_some(), "who has one keeps it");
        for _ in 0..3 {
            for n in 1..count {
                let at = from + each * u64::from(n);
                assert_eq!(space.short(at, 65536), None);
                // SAFETY: nobody else writes here.
                let copy = unsafe { kept.get(at, 65536) }.expect("a copy");
                assert!(copy.1 != 0 && copy.1 < super::super::space::SHORT);
            }
            kept.frame();
        }
        // Each once, however often it is asked for.
        assert_eq!((kept.numbers(), locked(&kept.rooms).chunks.len()), ((u64::from(count) - 1, 0, 0), 3));
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    #[test]
    fn freed_blocks_split_and_merge_across_size_classes() {
        let mut pool = BuddyPool::default();
        pool.add_chunk(0);

        // Take 64 KiB and split it down into two 32 KiB halves after returning it.
        let large = pool.take(64 << 10).expect("64 KiB");
        assert_eq!(large, SlabBlock { chunk: 0, at: 0 });
        pool.give_back(large, 64 << 10);
        assert_eq!(pool.free[ORDERS - 1].len(), 1, "merged back into a full 4 MiB chunk");

        let a = pool.take(32 << 10).expect("32 KiB a");
        let b = pool.take(32 << 10).expect("32 KiB b");
        assert_eq!((a.at, b.at), (0, 32 << 10));

        // Return in reverse order; buddies coalesce so a 64 KiB request reuses offset 0.
        pool.give_back(b, 32 << 10);
        pool.give_back(a, 32 << 10);
        let merged = pool.take(64 << 10).expect("reused 64 KiB");
        assert_eq!(merged, SlabBlock { chunk: 0, at: 0 });

        // Returning the whole block restores a single free chunk across all orders.
        pool.give_back(merged, 64 << 10);
        assert_eq!(pool.free[ORDERS - 1].len(), 1);
        assert!(pool.free[..ORDERS - 1].iter().all(BTreeSet::is_empty));
    }

    #[test]
    fn request_counts_include_shared_and_independent_shards() {
        let shards: [Shard; 5] = std::array::from_fn(|_| Shard::default());
        std::thread::scope(|scope| {
            for own in &shards[1..] {
                scope.spawn(|| {
                    for _ in 0..512 {
                        drop(shards[0].request());
                        drop(own.request());
                    }
                });
            }
        });
        assert_eq!(shards[0].asked.load(Relaxed), 2048);
        assert!(shards[1..].iter().all(|s| s.asked.load(Relaxed) == 512));
        assert_eq!(requests(&shards), 4096);
    }

    #[test]
    fn a_copy_serves_until_its_memory_is_written_again() {
        let Some(gpu) = Gpu::get() else { return };
        let space = Arc::new(Space::new(&gpu.device).expect("the space"));
        let kept = Kept::new(space.clone());
        let address = (7u64 << 30) + 65536 - 32;
        space.hold(address, 4096).expect("held");
        let write = |to: u64, value: u32, words: usize| {
            let bytes = vec![value; words];
            // SAFETY: our own words.
            unsafe { space.write(to, bytes.as_ptr().cast(), 4 * words as u64) }.expect("written");
        };
        // (Over the end of a piece of 64 KiB.)
        write(address, 5, 48);
        // SAFETY: nobody else writes here.
        let get = |size: u32| unsafe { kept.get(address, size) };
        let first = get(192).expect("a copy");
        assert!(first.0 % 256 == 0 && first.1 % 256 == 0 && first.1 < super::super::space::SHORT);
        let chunk = |at: u64| {
            let r = locked(&kept.rooms);
            let c = r.chunks.iter().find(|c| (c.va..c.va + c.bytes).contains(&at)).expect("a chunk");
            (c.resource.clone(), at - c.va)
        };
        let words = |at: u64| {
            let (buffer, place) = chunk(at);
            let bytes = gpu.read_buffer(&buffer, place, 192);
            (u32::from_le_bytes(bytes[..4].try_into().unwrap()), u32::from_le_bytes(bytes[188..].try_into().unwrap()))
        };
        assert_eq!(words(first.0), (5, 5));
        for _ in 0..3 {
            assert_eq!(get(192), Some(first));
        }
        assert_eq!(kept.numbers(), (1, 0, 0));
        assert_eq!(requests(&kept.shards), 4);
        // Written in the second piece alone: the copy is made again, in its place. Another length is another copy.
        write(address + 188, 6, 1);
        assert_eq!((get(192), words(first.0), kept.numbers()), (Some(first), (5, 6), (1, 1, 0)));
        assert!(get(64).is_some_and(|c| c.0 != first.0) && kept.numbers() == (2, 1, 0));
        // What changes behind the engine's back is found by looking, and put right.
        // SAFETY: mapped memory of the card's.
        unsafe { space.pointer(address).unwrap().cast::<u32>().write_unaligned(9) };
        for _ in 0..8 * SHARDS {
            kept.frame();
            assert!(get(192).is_some());
        }
        assert_eq!((words(first.0), kept.numbers().2 >= 1), ((9, 6), true));
        // Unused for long it goes, and its room serves the next.
        for _ in 0..IDLE as usize + SHARDS {
            kept.frame();
        }
        assert_eq!(locked(&kept.shards[kept.shard(address)].copies).len(), 0);
        assert!(get(192).is_some() && locked(&kept.rooms).chunks.len() == 1);
        let asked = requests(&kept.shards);
        // No memory, or memory nobody sees written: no copy.
        // SAFETY: as above.
        unsafe { assert!(kept.get(9 << 30, 64).is_none() && kept.get(address, 0).is_none()) };
        let line = kept.line();
        assert!(line.contains(&format!("asked for {asked} times")));
        println!("{line}");
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }
}
