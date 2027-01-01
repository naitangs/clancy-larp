use std::cell::{Cell, RefCell};

use super::*;

thread_local! {
    /// How often the pool and the engine did not agree.
    pub(super) static WRONG: Cell<u32> = const { Cell::new(0) };
    /// What is being read into.
    static AWAITED: RefCell<Vec<std::ops::Range<usize>>> = const { RefCell::new(Vec::new()) };
}

const MB: usize = 1 << 20;

fn awaited(at: usize, bytes: usize) -> bool {
    AWAITED.with_borrow(|all| all.iter().any(|one| one.start < at + bytes && at < one.end))
}

fn pool(bytes: usize, budget: usize) -> Pool {
    let figure = |value: usize| -> &'static AtomicU64 { Box::leak(Box::new(AtomicU64::new(value as u64))) };
    let starved = Box::leak(Box::new(AtomicU8::new(0)));
    Pool::new(memory::range(bytes, 0, false).unwrap(), bytes, Figures { used: figure(0), most: figure(0), budget: figure(budget), starved }, awaited)
}

/// A list as the engine makes it.
struct Asks(Vec<u64>);

impl Asks {
    fn new(processor: &[usize], card: &[usize]) -> Asks {
        let mut words = vec![processor.len() as u64 | (card.len() as u64) << 8, 0];
        processor.iter().chain(card).for_each(|&bytes| words.extend([0, 0, bytes as u64]));
        words.push(0);
        Asks(words)
    }
    fn stays(&mut self, slots: u64) {
        self.0[0] |= slots << 16;
    }
    fn list(&mut self) -> List {
        // SAFETY: a whole list, lent to the pool for a call.
        unsafe { List::new(self.0.as_mut_ptr().cast()) }
    }
    fn at(&self, chunk: usize) -> usize {
        self.0[3 + 3 * chunk] as usize
    }
}

fn used(pool: &Pool) -> usize {
    pool.figures.used.load(Relaxed) as usize
}

/// Nothing is in use, and all room is one again.
fn is_empty(pool: &Pool) -> bool {
    used(pool) == 0 && pool.blocks.is_empty() && pool.shared.is_empty() && pool.landing.is_empty() && pool.free.0 == Free::new(pool.pages).0
        && pool.room.iter().flatten().all(BTreeSet::is_empty)
}

#[test]
fn chunks_have_memory_where_the_engine_expects_it() {
    let mut p = pool(64 * MB, 32 * MB);
    let mut a = Asks::new(&[100, 0, 61_441, 61_442, 3 * PAGE], &[5000, 200_000]);
    assert!(p.hand_out(a.list()));
    assert_eq!(a.0[1] as usize, a.at(0), "the address of the first");
    for (i, bytes) in [100, 0, 61_441, 61_442, 3 * PAGE, 5000, 200_000].into_iter().enumerate() {
        assert!(a.at(i) >= p.at && a.at(i) + bytes <= p.at + 64 * MB);
        // SAFETY: memory the pool gave.
        unsafe { (a.at(i) as *mut u8).write_bytes(7, bytes) };
    }
    assert!((0..3).all(|i| a.at(i).is_multiple_of(SLOT)) && a.at(3).is_multiple_of(PAGE));
    assert!((a.at(4) - p.at).is_multiple_of(4 * PAGE) && (a.at(6) - p.at).is_multiple_of(4 * PAGE));
    // The two small ones lie in one page, the third fills one, and the card's has its own.
    assert_eq!((a.at(0) / PAGE, a.at(0) + SLOT), (a.at(1) / PAGE, a.at(1)));
    assert_eq!(used(&p), (1 + 1 + 1 + 3 + 1 + 4) * PAGE);
    p.give_back(a.list());
    assert!(is_empty(&p) && WRONG.get() == 0);
    assert_eq!(p.figures.most.load(Relaxed) as usize, 11 * PAGE);
    // The memory is still there for the next.
    assert_eq!(p.kept.pages, 11);
    assert!(p.hand_out(a.list()));
    // SAFETY: as above.
    assert_eq!(unsafe { (a.at(6) as *const u8).read() }, 7);
}

#[test]
fn a_list_gets_all_or_nothing() {
    let mut p = pool(4 * MB, 2 * MB);
    let mut first = Asks::new(&[1000], &[MB]);
    assert!(p.hand_out(first.list()));
    let before = used(&p);
    // Over the budget at once; then only with its last small chunk, which would need another page.
    let mut large = Asks::new(&[], &[MB]);
    let mut close = Asks::new(&[1000], &[MB - PAGE, 1000]);
    // (Its first chunk may not take the page its second was promised.)
    let mut close_too = Asks::new(&[61_441], &[MB - PAGE]);
    assert!(!p.hand_out(large.list()) && !p.hand_out(close.list()) && !p.hand_out(close_too.list()));
    assert_eq!((used(&p), p.figures.starved.load(Relaxed), p.counts.over_budget), (before, 1, 3));
    // More addresses than there are, for whatever budget.
    p.figures.budget.store(u64::MAX, Relaxed);
    let mut huge = Asks::new(&[5000], &[MB, 3 * MB]);
    assert!(!p.hand_out(huge.list()) && p.counts.no_room == 1 && used(&p) == before);
    let mut impossible = Asks::new(&[usize::MAX], &[]);
    assert!(!p.hand_out(impossible.list()));
    p.give_back(first.list());
    assert!(is_empty(&p) && WRONG.get() == 0);
}

#[test]
fn what_is_to_stay_stays() {
    let mut p = pool(16 * MB, 16 * MB);
    // Five slots of a page of its own: the others are for others then.
    let mut a = Asks::new(&[300, PAGE], &[]);
    assert!(p.hand_out(a.list()));
    a.stays(5);
    p.give_back(a.list());
    assert_eq!(used(&p), PAGE);
    let mut b = Asks::new(&[11 * SLOT], &[]);
    assert!(p.hand_out(b.list()));
    assert_eq!((b.at(0), used(&p)), (a.at(1) + 5 * SLOT, PAGE));
    let mut rest = Asks::new(&[5 * SLOT], &[]);
    rest.0[3] = a.at(1) as u64;
    p.give_back(rest.list());
    p.give_back(b.list());
    assert!(is_empty(&p));
    // Of slots, some slots; all of a page: nothing goes.
    for (bytes, stays) in [(9 * SLOT, 2), (PAGE, 16)] {
        let mut a = Asks::new(&[bytes], &[]);
        assert!(p.hand_out(a.list()));
        a.stays(stays);
        p.give_back(a.list());
        let mut rest = Asks::new(&[stays as usize * SLOT], &[]);
        rest.0[3] = a.at(0) as u64;
        assert_eq!(used(&p), PAGE);
        p.give_back(rest.list());
        assert!(is_empty(&p));
    }
    // Of seven pages, two and a half.
    let mut a = Asks::new(&[7 * PAGE], &[]);
    assert!(p.hand_out(a.list()));
    a.stays(40);
    p.give_back(a.list());
    assert_eq!(used(&p), 3 * PAGE);
    let mut b = Asks::new(&[], &[4 * PAGE]);
    assert!(p.hand_out(b.list()));
    assert_eq!(b.at(0), a.at(0) + 4 * PAGE);
    let mut rest = Asks::new(&[40 * SLOT], &[]);
    rest.0[3] = a.at(0) as u64;
    p.give_back(rest.list());
    p.give_back(b.list());
    assert!(is_empty(&p) && WRONG.get() == 0);
}

#[test]
fn a_chunk_may_come_back_in_pieces() {
    let mut p = pool(16 * MB, 16 * MB);
    // One page: its last three slots, which somebody else gets then; the others.
    let mut a = Asks::new(&[PAGE], &[]);
    assert!(p.hand_out(a.list()));
    let piece = |at: usize, slots: usize, card: bool| {
        let mut piece = if card { Asks::new(&[], &[slots * SLOT]) } else { Asks::new(&[slots * SLOT], &[]) };
        piece.0[3] = at as u64;
        piece
    };
    p.give_back(piece(a.at(0) + 13 * SLOT, 3, false).list());
    let mut b = Asks::new(&[2 * SLOT], &[]);
    assert!(p.hand_out(b.list()) && b.at(0) == a.at(0) + 13 * SLOT && used(&p) == PAGE);
    p.give_back(piece(a.at(0), 13, false).list());
    assert_eq!(used(&p), PAGE);
    p.give_back(b.list());
    assert!(is_empty(&p));
    // Seventy slots, five pages: some from the middle, over a page's end; what is before them; then the rest, of which the last page has only six.
    let mut a = Asks::new(&[], &[70 * SLOT - 5]);
    assert!(p.hand_out(a.list()));
    for (from, slots, pages) in [(20, 30, 4), (0, 20, 2), (50, 20, 0)] {
        p.give_back(piece(a.at(0) + from * SLOT, slots, true).list());
        assert_eq!(used(&p), pages * PAGE, "from {from}");
    }
    assert!(is_empty(&p) && WRONG.get() == 0);
    // More than the chunk has: nothing of it.
    assert!(p.hand_out(a.list()));
    p.give_back(piece(a.at(0) + 64 * SLOT, 7, true).list());
    assert_eq!((used(&p), WRONG.get(), p.blocks.len()), (5 * PAGE, 1, 1));
}

#[test]
fn nobody_gets_memory_something_is_still_read_into() {
    let mut p = pool(MB, MB);
    let mut a = Asks::new(&[], &[MB / 2]);
    assert!(p.hand_out(a.list()));
    AWAITED.set(std::iter::once(a.at(0) + PAGE..a.at(0) + PAGE + 1).collect());
    p.give_back(a.list());
    assert_eq!((used(&p), p.landing.len(), p.counts.landed_late), (0, 1, 1));
    let (mut b, mut c) = (Asks::new(&[], &[MB / 2]), Asks::new(&[], &[MB / 2]));
    assert!(p.hand_out(b.list()) && b.at(0) != a.at(0) && !p.hand_out(c.list()));
    AWAITED.take();
    assert!(p.hand_out(c.list()) && c.at(0) == a.at(0));
    p.give_back(b.list());
    p.give_back(c.list());
    assert!(is_empty(&p) && WRONG.get() == 0);
}

#[test]
fn what_nobody_has_does_not_come_back() {
    let mut p = pool(4 * MB, 4 * MB);
    let mut a = Asks::new(&[100, 300_000], &[]);
    assert!(p.hand_out(a.list()));
    let mut elsewhere = Asks::new(&[100, 300_000, 100, PAGE], &[]);
    elsewhere.0[3] = (a.at(0) + SLOT) as u64;
    elsewhere.0[6] = (a.at(1) + PAGE) as u64;
    elsewhere.0[9] = (p.at + 8 * MB) as u64;
    elsewhere.0[12] = (p.at - PAGE) as u64;
    p.give_back(elsewhere.list());
    assert_eq!((WRONG.get(), used(&p)), (4, 6 * PAGE));
    p.give_back(a.list());
    assert!(is_empty(&p) && WRONG.get() == 4);
    p.give_back(a.list());
    assert!(is_empty(&p) && WRONG.get() == 6);
}

#[test]
fn memory_waits_a_while_for_the_next() {
    let mut kept = Kept::new(1000, 10);
    let gone = RefCell::new(Vec::new());
    let give = |kept: &mut Kept, page, pages| kept.give(page, pages, |page, pages| gone.borrow_mut().push((page, pages)));
    give(&mut kept, 100, 6);
    give(&mut kept, 200, 4);
    assert!(gone.borrow().is_empty() && kept.pages == 10);
    // Two of the first are in use again; the rest of them have to go for the next, on both sides of those.
    assert!(kept.take(102, 2) && !kept.take(105, 2) && kept.pages == 7);
    give(&mut kept, 300, 4);
    assert_eq!((gone.take(), kept.pages), (vec![(100, 2), (104, 1)], 8));
    assert!(kept.take(200, 4) && kept.take(300, 4) && kept.pages == 0);
    // More than there is room for at all.
    give(&mut kept, 0, 64);
    assert_eq!((gone.take(), kept.pages), (vec![(0, 64)], 0));
}

#[test]
fn kept_pages_cross_words_without_releasing_live_neighbours() {
    let mut kept = Kept::new(320, 196);
    let mut gone = Vec::new();
    kept.give(62, 196, |_, _| panic!("within budget"));
    assert!(kept.take(64, 2));
    assert!(kept.take(130, 1));
    assert!(kept.take(135, 3));
    assert!(!kept.take(257, 2));
    // The queued range now has holes, including two in the same word.
    kept.give(268, 8, |first, pages| gone.push((first, pages)));
    assert_eq!(gone, [(62, 2), (66, 64), (131, 4), (138, 119)]);
    assert_eq!(kept.pages, 8);
    assert!(kept.take(268, 8));
    assert_eq!(kept.pages, 0);
}

#[test]
fn retaken_blocks_do_not_split_the_next_release() {
    let mut kept = Kept::new(512, 256);
    for _ in 0..128 {
        kept.give(0, 128, |_, _| panic!("within budget"));
        assert!(kept.take(0, 128));
    }
    let mut gone = Vec::new();
    kept.give(128, 256, |_, _| panic!("within budget"));
    // One whole word is back in use between the two remaining runs.
    assert!(kept.take(192, 64));
    kept.give(384, 65, |first, pages| gone.push((first, pages)));
    assert_eq!(gone, [(128, 64), (256, 128)]);
    assert!(kept.take(384, 65));
    assert_eq!(kept.pages, 0);
}

#[test]
fn what_came_back_last_goes_last() {
    let gone = RefCell::new(Vec::new());
    let give = |kept: &mut Kept, page, pages| kept.give(page, pages, |page, pages| gone.borrow_mut().push((page, pages)));
    let mut kept = Kept::new(200, 2);
    give(&mut kept, 0, 1);
    give(&mut kept, 1, 1);
    // The first is used again and comes back: the other has waited longer now.
    assert!(kept.take(0, 1));
    give(&mut kept, 0, 1);
    assert!(gone.borrow().is_empty());
    give(&mut kept, 2, 1);
    assert_eq!((gone.take(), kept.pages), (vec![(1, 1)], 2));
    // The same for a part of a block, over the end of a word.
    let mut kept = Kept::new(200, 8);
    give(&mut kept, 60, 8);
    assert!(kept.take(63, 2));
    give(&mut kept, 63, 2);
    give(&mut kept, 100, 6);
    assert_eq!((gone.take(), kept.pages), (vec![(60, 3), (65, 3)], 8));
    assert!(kept.take(63, 2) && kept.take(100, 6) && kept.pages == 0);
}

#[test]
fn what_is_used_again_and_again_does_not_pile_up() {
    let mut kept = Kept::new(256, 128);
    kept.give(200, 1, |_, _| panic!("there is room"));
    for n in 0..100_000 {
        kept.give(n % 16 * 8, 8, |_, _| panic!("there is room"));
        assert!(kept.take(n % 16 * 8, 8));
    }
    assert!(kept.order.len() <= 2 * OVER, "{}", kept.order.len());
    assert!(kept.pages == 1 && kept.order.front() == Some(&(200, 1, 1)), "what still waits has kept its place");
}

#[test]
fn runs_of_slots() {
    assert_eq!([0, 0xFFFF, 0b1111_0000_0011_1111, 0x7FFF, 0x5555].map(longest_run), [16, 0, 6, 1, 1]);
    assert_eq!((first_run(0b1011, 1), first_run(0b1011, 2), first_run(0, 16), first_run(1, 16)), (Some(2), Some(4), Some(0), None));
    assert_eq!([0, 1, 4096, 4097, 61_441, 65_537].map(slots_of), [1, 1, 1, 2, 16, 17]);
    assert_eq!([61_442, 65_536, 65_537].map(pages_of), [1, 1, 2]);
    let block = Block { order: 2, slots: 37, side: Side::Card };
    assert_eq!((block.pages(), [0, 1, 2, 3, u32::MAX].map(|page| block.slots_in(page))), (3, [0xFFFF, 0xFFFF, 0x1F, 0, 0]));
}

#[test]
fn the_log_says_what_there_is_of_textures_and_who_is_over_the_budget() {
    let mut used = [0; KINDS];
    let mut shares = [100 << 20; KINDS];
    (used[TEXTURES], shares[TEXTURES]) = (490 << 20, 691 << 20);
    assert_eq!(kinds_line(used, shares, 0.75), "textures have 490 of 691 MiB and 75 % of their size");
    used[4] = 120 << 20;
    assert_eq!(kinds_line(used, shares, 1.0), "textures have 490 of 691 MiB and 100 % of their size, over their budget: kind 4 has 120 of 100 MiB");
    // What the pool is full of is said only while somebody is refused.
    assert_eq!(full_line(0, used), "");
    assert_eq!(full_line(3, used), "; the pool is full: the ten kinds have 610 MiB of it (490, 0, 0, 0, 120, 0, 0, 0, 0, 0)");
}

/// Lists of all kinds come and go in any order: nobody has what somebody else has, and in the end nothing is in use.
#[test]
fn all_kinds_of_lists_in_any_order() {
    let mut state = 0x2545_F491_4F6C_DD1D_u64;
    let mut next = |below: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 20) as usize % below
    };
    let mut p = pool(256 * MB, 48 * MB);
    let mut live: Vec<(Asks, u8)> = Vec::new();
    let mut taken: BTreeMap<usize, usize> = BTreeMap::new();
    let (mut out, mut refused) = (0, 0);
    for round in 0..6000 {
        if next(5) < 3 {
            let mut sizes = |n: usize| -> Vec<usize> {
                (0..next(n)).map(|_| match next(4) { 0 => next(5000), 1 => next(70_000), 2 => next(300_000), _ => next(2 * MB) }).collect()
            };
            let (processor, card) = (sizes(4), sizes(4));
            let mut asks = Asks::new(&processor, &card);
            if !p.hand_out(asks.list()) {
                refused += 1;
                continue;
            }
            out += 1;
            let sign = round as u8;
            for (i, &bytes) in processor.iter().chain(&card).enumerate() {
                let (at, end) = (asks.at(i), asks.at(i) + bytes.max(1));
                assert!(taken.range(..end).next_back().is_none_or(|(_, &before)| before <= at), "somebody has it");
                taken.insert(at, end);
                // SAFETY: memory the pool gave.
                unsafe { [at, end - 1].iter().for_each(|&at| (at as *mut u8).write(sign)) };
            }
            live.push((asks, sign));
        } else if !live.is_empty() {
            let (mut asks, sign) = live.swap_remove(next(live.len()));
            for i in 0..asks.list().count() {
                let end = taken.remove(&asks.at(i)).unwrap();
                // SAFETY: as above.
                assert!(unsafe { (asks.at(i) as *const u8).read() == sign && ((end - 1) as *const u8).read() == sign }, "somebody wrote there");
            }
            p.give_back(asks.list());
        }
        let own: u32 = p.blocks.values().map(Block::pages).sum();
        assert_eq!(used(&p), (own as usize + p.shared.len()) * PAGE);
        assert!(used(&p) <= 48 * MB, "over the budget");
        assert!(p.kept.pages as usize * PAGE <= KEPT, "too much kept");
    }
    assert!(out > 1000 && refused > 100, "{out} out, {refused} refused");
    live.iter_mut().for_each(|(asks, _)| p.give_back(asks.list()));
    assert!(is_empty(&p) && WRONG.get() == 0);
}

#[test]
fn the_engine_aims_for_more_once_the_world_has_stood_for_a_while() {
    let begins = Instant::now();
    assert!(!world_stands(false, begins + STANDS * 9), "no world yet");
    assert!(!world_stands(true, begins + STANDS * 10));
    assert!(!world_stands(true, begins + STANDS * 11 - Duration::from_secs(1)));
    assert!(world_stands(false, begins + STANDS * 11), "a menu over it changes nothing");
}
