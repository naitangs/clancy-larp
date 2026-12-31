//! Our lists on the card's queues, in the engine's order (`docs/PC_RENDER.md`, "Submission").
//!
//! The engine takes lists, closes them, publishes them in batches, and a thread of its own gives those to its queues. It still does, but the
//! lists and queues it has are ours ([`super::objects`]). A list of the engine's is no more than an order: which lists of ours run, which
//! word it waits for, which it writes behind that ([`Order`]). Its five queues are five of the card's, and each gets that order as it is.
//! (With one of the card's for the four that only have dispatches a frame took as long; and what waits there for a word that is written later
//! has to be held back here, for a queue that waits does nothing else.)
//!
//! **Words.** The engine's queues wait for each other with words in memory whose values only rise. On the card each is a fence
//! ([`Signals`]): the write is a signal, the wait a wait, and either may come first. The memory follows when the card has come that far,
//! which a thread sees to ([`Submission::work`]): the engine's processor looks at some, and at the words of the batches.
//!
//! A list and its memory are used again when the card is through with their batch. What was used last is used next, so that few are in use. To begin
//! them anew takes the driver up to half a millisecond after a long list, so a thread of its own does it ahead ([`Submission::make_ready`]).
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Acquire, Ordering::Relaxed, Ordering::Release};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentThread, INFINITE, SetEvent, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL, THREAD_PRIORITY_HIGHEST, WaitForSingleObject, WaitOnAddress,
    WakeByAddressAll,
};
use windows::core::Interface;

use super::clock;
use super::files::word;
use super::labels;
use super::mapper::Mapper;
use super::objects;
use super::recorder::{Lists, Open};
use super::slow::{self, On};
use crate::d3d::err;

/// The engine's queues: the one for graphics, four for dispatches alone.
pub(crate) const QUEUES: usize = 5;
/// How often words are looked at that no signal of a batch tells of (milliseconds).
const LOOK: u32 = 1;

/// How long [`Submission::still`] waits for the card, and for lists that are not sent yet: another thread may be about to.
const THROUGH: Duration = Duration::from_millis(500);
const UNSENT: Duration = Duration::from_millis(20);

pub(super) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// One thing the engine's list has its queue do.
pub(crate) enum Order {
    /// Run a list of ours.
    Run(Open),
    /// Go on when the word there is at least so much.
    Wait { address: u64, value: u64 },
    /// Write it when all before is done. Others may wait for it.
    Write { address: u64, value: u64 },
    /// The same for a word nobody waits for: it may be late.
    Note { address: u64, value: u32 },
}

/// The most a thread sleeps on a word before it looks again by itself (milliseconds): should nobody wake it, that costs a moment and not the game.
const ASLEEP: u32 = 25;

/// How the engine's threads waited for words of ours: over at once, soon, by our call, by the time ([`ASLEEP`]); how long they slept in all.
static WAITS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static SLEPT: AtomicU64 = AtomicU64::new(0);

/// A word of ours that the engine's processor looks at: how far a queue is.
#[repr(C, align(64))]
#[derive(Default)]
pub(crate) struct Word {
    value: AtomicU64,
    /// Events that somebody wants to be set, and from what value on.
    events: Mutex<Vec<(u64, usize)>>,
}

impl Word {
    pub(crate) fn address(&self) -> u64 {
        self.value.as_ptr() as u64
    }

    pub(crate) fn now(&self) -> u64 {
        self.value.load(Acquire)
    }

    pub(crate) fn reached(&self, value: u64) {
        self.value.store(value, Release);
        // Threads sleep on the word until it changes ([`Word::wait`]): Windows tells them, not the store.
        // SAFETY: an address is all this is: nothing is read there.
        unsafe { WakeByAddressAll(self.value.as_ptr().cast()) };
        lock(&self.events).retain(|&(from, event)| from > value || !set(event));
    }

    /// The calling thread sleeps until the word is at least `value`, compared as the engine does it: 56 bits, which may begin anew.
    pub(crate) fn wait(&self, value: u64) {
        let there = |now: u64| now.wrapping_sub(value) & 1 << 55 == 0;
        let over = |how: usize| {
            WAITS[how].fetch_add(1, Relaxed);
        };
        if there(self.now()) {
            return over(0);
        }
        // (Going to sleep and being woken takes longer than what is left of many of these waits.)
        for _ in 0..64 {
            std::hint::spin_loop();
            if there(self.now()) {
                return over(1);
            }
        }
        let since = Instant::now();
        let mut late = false;
        loop {
            let now = self.now();
            if there(now) {
                break;
            }
            // SAFETY: the word, and what it was, for as long as the call takes. (It comes back at once if that is not what is there any more.)
            late = unsafe { WaitOnAddress(self.value.as_ptr().cast(), (&raw const now).cast(), 8, Some(ASLEEP)) }.is_err();
        }
        SLEPT.fetch_add(since.elapsed().as_micros() as u64, Relaxed);
        slow::spent(On::Card, since.elapsed());
        over(if late { 3 } else { 2 });
    }

    /// `event` is set as soon as the word is at least `value`.
    pub(crate) fn tell(&self, value: u64, event: usize) {
        let mut events = lock(&self.events);
        // (Under the lock: what is reached meanwhile finds it there.)
        if self.now() >= value {
            set(event);
        } else {
            events.push((value, event));
        }
    }
}

/// Sets an event of the engine's. `true`: it is done with.
fn set(event: usize) -> bool {
    // SAFETY: an event the engine gave us for this.
    let _ = unsafe { SetEvent(HANDLE(event as *mut _)) };
    true
}

/// A list and the memory its commands are in.
struct Pair {
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList7,
    kind: usize,
    /// It is begun, and the card is not through with it; and whether it was sent to a queue.
    begun: bool,
    sent: bool,
    since: Instant,
}

/// What goes out with the next call, and what is told of with the next signal.
#[derive(Default)]
struct Going {
    group: Vec<Option<ID3D12CommandList>>,
    ran: Vec<(usize, Vec<u64>)>,
    notes: Vec<(u64, u32)>,
    signalled: u64,
    /// The queue it goes to. Another takes its place now and then ([`Submission::renew`]).
    queue: Option<ID3D12CommandQueue>,
}

/// What happens when a queue has come to signal `n`.
struct Landing {
    n: u64,
    /// The pairs that are free again, and what was in them ([`Open::marks`]).
    ran: Vec<(usize, Vec<u64>)>,
    notes: Vec<(u64, u32)>,
    word: Arc<Word>,
    value: u64,
}

/// One of the card's queues.
struct Card {
    kind: usize,
    done: ID3D12Fence,
    going: Mutex<Going>,
    landing: Mutex<VecDeque<Landing>>,
}

/// Since the start.
#[derive(Default)]
pub(crate) struct Counts {
    ran: [AtomicU64; QUEUES],
    calls: [AtomicU64; QUEUES],
    signals: AtomicU64,
    /// Lists that never ran: the engine's began anew or was none of ours, or they are of the wrong kind for the queue.
    stale: AtomicU64,
    nowhere: AtomicU64,
    wrong: AtomicU64,
    /// Time in the queues' `ExecuteCommandLists`.
    microseconds: AtomicU64,
    /// The longest time from a list's beginning until the card was through with it, in microseconds, since the last line. (What lists use is given
    /// back some frames after its last use: they have to be through by then.)
    longest: AtomicU64,
    /// Lists that were begun anew when somebody wanted one, not ahead of that, and the microseconds that took.
    unready: AtomicU64,
    waited: AtomicU64,
}

/// See the module.
pub(crate) struct Submission {
    device: ID3D12Device1,
    /// Who puts memory behind addresses our lists use: the queues wait for it.
    mapper: Arc<Mapper>,
    pairs: Mutex<Vec<Pair>>,
    /// Pairs nobody uses, by kind: as the card left them, and begun anew.
    free: [Mutex<Vec<usize>>; 2],
    ready: [Mutex<Vec<usize>>; 2],
    /// Whether there are more of the first kind since [`Self::make_ready`] looked.
    more: (Mutex<bool>, Condvar),
    cards: [Card; QUEUES],
    signals: Signals,
    /// Queues that others took the place of, each with a fence that says 1 when it is through.
    before: Mutex<Vec<(ID3D12CommandQueue, ID3D12Fence)>>,
    pub(crate) counts: Counts,
}

impl Submission {
    /// `graphics`: the card's queue that runs the engine's graphics queue. Those for its compute queues are made here.
    pub(crate) fn new(device: &ID3D12Device, graphics: ID3D12CommandQueue, mapper: Arc<Mapper>) -> Result<Submission, String> {
        let card = |queue: ID3D12CommandQueue, kind| -> Result<Card, String> {
            // SAFETY: a plain creation.
            let done = unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.map_err(err("a fence for our lists"))?;
            Ok(Card { kind, done, going: Mutex::new(Going { queue: Some(queue), ..Going::default() }), landing: Mutex::default() })
        };
        let compute = || {
            let desc = D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_COMPUTE, ..Default::default() };
            // SAFETY: a plain creation.
            card(unsafe { device.CreateCommandQueue(&desc) }.map_err(err("a queue for dispatches"))?, 1)
        };
        Ok(Submission {
            cards: [card(graphics, 0)?, compute()?, compute()?, compute()?, compute()?],
            device: device.cast().map_err(err("a device that waits for several fences"))?,
            mapper,
            pairs: Mutex::default(),
            free: Default::default(),
            ready: Default::default(),
            more: Default::default(),
            signals: Signals::new(device)?,
            before: Mutex::default(),
            counts: Counts::default(),
        })
    }

    /// The card's queue for one of the engine's, as it is now.
    pub(crate) fn queue(&self, which: usize) -> ID3D12CommandQueue {
        lock(&self.cards[which].going).queue.clone().expect("every card has its queue")
    }

    /// New queues of the card's take the place of those there are ([`super::renew`]). What they get runs behind all the old ones were given: order stays as
    /// it was. `graphics`: that one too. (By the thread that shows the frames, before it gives the card anything for one.)
    pub(crate) fn renew(&self, graphics: bool) -> Result<(), String> {
        for card in self.cards.iter().skip(usize::from(!graphics)) {
            let kind = if card.kind == 0 { D3D12_COMMAND_LIST_TYPE_DIRECT } else { D3D12_COMMAND_LIST_TYPE_COMPUTE };
            // SAFETY: a plain creation.
            let turn: ID3D12Fence =
                unsafe { self.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.map_err(err("a fence between two queues"))?;
            let mut g = lock(&card.going);
            let which = self.cards.iter().position(|c| std::ptr::eq(c, card)).unwrap_or(0);
            self.flush(which, &mut g);
            let Some(old) = g.queue.as_ref() else { continue };
            // SAFETY: live queue and a fence of ours.
            unsafe { old.Signal(&turn, 1).map_err(err("the old queue's signal"))? };
            // SAFETY: fence and event are local and valid for the wait; WaitForSingleObject is bounded to 2 s.
            let drained = unsafe {
                if turn.GetCompletedValue() >= 1 {
                    true
                } else if let Ok(ev) = CreateEventW(None, false, false, None) {
                    let ok = turn.SetEventOnCompletion(1, ev).is_ok() && WaitForSingleObject(ev, 2000) == WAIT_OBJECT_0;
                    let _ = CloseHandle(ev);
                    ok
                } else {
                    false
                }
            };
            if drained {
                // Drop the old queue before creating the new one so driver scratch memory is released first.
                // `g` stays locked while `g.queue` is temporarily `None`, so concurrent callers never observe it empty.
                drop(g.queue.take());
                // SAFETY: a plain creation.
                let new: ID3D12CommandQueue = unsafe {
                    self.device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: kind, ..Default::default() }).map_err(err("a queue anew"))?
                };
                g.queue = Some(new);
            } else {
                // Fallback if the old queue did not drain within 2 s: chain behind `turn` and defer release.
                // SAFETY: plain creation and live queues/fence.
                let new: ID3D12CommandQueue = unsafe {
                    self.device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: kind, ..Default::default() }).map_err(err("a queue anew"))?
                };
                unsafe { new.Wait(&turn, 1).map_err(err("the new queue's wait"))? };
                if let Some(old) = g.queue.replace(new) {
                    lock(&self.before).push((old, turn));
                }
            }
        }
        Ok(())
    }

    /// The queues of before go, as far as the card is through with them.
    pub(crate) fn let_go(&self) {
        // SAFETY: a plain query.
        lock(&self.before).retain(|(_, turn)| unsafe { turn.GetCompletedValue() } == 0);
    }

    /// The engine's queue `which` is given a list with this in it. (It may stay here until [`Self::sent`].)
    pub(crate) fn go(&self, which: usize, orders: Vec<Order>) {
        let card = &self.cards[which];
        let mut g = lock(&card.going);
        for order in orders {
            match order {
                Order::Run(open) => {
                    let kind = {
                        let pair = &mut lock(&self.pairs)[open.number];
                        pair.sent = true;
                        pair.kind
                    };
                    match open.list.cast::<ID3D12CommandList>() {
                        Ok(list) if kind == card.kind => {
                            super::listing::ran(open.name, which);
                            super::neural::ran(open.name);
                            super::generate::ran(open.name);
                            labels::went("run", which, open.name, 0);
                            g.group.push(Some(list));
                            g.ran.push((open.number, open.marks));
                            self.counts.ran[which].fetch_add(1, Relaxed);
                        }
                        _ => self.lost(open, &self.counts.wrong),
                    }
                }
                Order::Wait { address, value } => {
                    self.flush(which, &mut g);
                    labels::went("waits", which, address, value);
                    if let Some(queue) = &g.queue {
                        self.signals.wait(queue, address, value);
                    }
                }
                Order::Write { address, value } => {
                    self.flush(which, &mut g);
                    labels::went("writes", which, address, value);
                    if let Some(queue) = &g.queue {
                        self.signals.write(queue, address, value);
                    }
                }
                Order::Note { address, value } => g.notes.push((address, value)),
            }
        }
    }

    /// That was all of a call of the engine's: it goes out.
    pub(crate) fn sent(&self, which: usize) {
        self.flush(which, &mut lock(&self.cards[which].going));
    }

    fn flush(&self, which: usize, g: &mut Going) {
        if g.group.is_empty() {
            return;
        }
        let Some(queue) = &g.queue else { return };
        let began = Instant::now();
        // (If that fails the device is gone, and the next call says it.)
        let _ = self.mapper.before(queue);
        if which == 0 {
            super::lead::sent(g.signalled + 1);
        }
        // SAFETY: closed lists of the queue's kind, which nobody records into before the card is through with them.
        unsafe { queue.ExecuteCommandLists(&g.group) };
        labels::went("called", which, began.elapsed().as_micros() as u64, g.group.len() as u64);
        g.group.clear();
        self.counts.calls[which].fetch_add(1, Relaxed);
        self.counts.microseconds.fetch_add(began.elapsed().as_micros() as u64, Relaxed);
        slow::spent(On::Lists, began.elapsed());
    }

    /// The engine wants `word` to say `value` when its queue has come so far: the end of a batch.
    pub(crate) fn signal(&self, which: usize, word: &Arc<Word>, value: u64) {
        let card = &self.cards[which];
        let mut g = lock(&card.going);
        self.flush(which, &mut g);
        g.signalled += 1;
        let n = g.signalled;
        labels::went("ends", which, word.address(), value);
        let (ran, notes) = (std::mem::take(&mut g.ran), std::mem::take(&mut g.notes));
        lock(&card.landing).push_back(Landing { n, ran, notes, word: word.clone(), value });
        self.counts.signals.fetch_add(1, Relaxed);
        // SAFETY: the queue's own fence. (If it fails the device is gone, and the next call says it.)
        let _ = g.queue.as_ref().map(|queue| unsafe { queue.Signal(&card.done, n) });
    }

    /// The engine's processor wrote a word that a queue may wait for.
    pub(crate) fn told(&self, address: u64, value: u64) {
        labels::went("told", 0, address, value);
        self.signals.told(address, value, &self.mapper);
    }

    /// For a game that stands still: to how many of its signals each queue has come, and whether the card is there. (Nobody is waited for: whoever
    /// stands still may have a lock of ours.)
    pub(crate) fn how_far(&self) -> String {
        let queue = |card: &Card| {
            // SAFETY: a plain query.
            let done = unsafe { card.done.GetCompletedValue() };
            match card.going.try_lock() {
                Ok(g) => format!("{done} of {}", g.signalled),
                Err(_) => format!("{done}, and somebody is just handing it work"),
            }
        };
        let far: Vec<String> = self.cards.iter().map(queue).collect();
        // SAFETY: a plain query.
        let there = unsafe { self.device.GetDeviceRemovedReason() }.map_or_else(|why| format!("is gone: {why}"), |()| "is there".into());
        format!("the card {there}, and its queues have come to signal {}", far.join("; "))
    }

    /// Does what waited for the card, as far as it has come. How far that is.
    pub(crate) fn land(&self) -> [u64; QUEUES] {
        // SAFETY: plain queries. (A device that is gone says all ones: nothing of it matters any more.)
        let done: [u64; QUEUES] = std::array::from_fn(|which| unsafe { self.cards[which].done.GetCompletedValue() });
        if done.contains(&u64::MAX) {
            super::crash::stops();
            // Before any list goes back and is begun anew: what the runtime kept is read as it stood when the card stopped.
            super::crash::told(&self.device);
        }
        // (Behind that: a batch that is through finds the words it wrote in memory before its own is.)
        self.signals.look(&self.mapper);
        let mut returned = Vec::new();
        for (card, &done) in self.cards.iter().zip(&done) {
            loop {
                let l = {
                    let mut landing = lock(&card.landing);
                    if landing.front().is_none_or(|l| l.n > done) {
                        break;
                    }
                    landing.pop_front().expect("just seen")
                };
                returned.clear();
                for (pair, marks) in &l.ran {
                    clock::landed(card.kind, *pair, marks);
                    super::work::landed(card.kind, *pair);
                    returned.push(*pair);
                }
                self.give_back_batch(card.kind, &returned);
                for &(address, value) in &l.notes {
                    if word(address & !7).is_some() {
                        // SAFETY: memory of the title's, which its card's queue was told to write.
                        unsafe { AtomicU32::from_ptr(address as *mut u32) }.store(value, Release);
                    }
                }
                if card.kind == 0 {
                    super::lead::done(l.n);
                }
                labels::went("through", card.kind, l.word.address(), l.value);
                l.word.reached(l.value);
            }
        }
        done
    }

    /// Follows the queues until the process ends.
    pub(crate) fn work(&self) {
        // SAFETY: this thread's own. (The engine's threads wait for what it writes.)
        let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
        let fences: [Option<ID3D12Fence>; QUEUES] = std::array::from_fn(|which| Some(self.cards[which].done.clone()));
        let mut gone = false;
        loop {
            let done = self.land();
            if done.contains(&u64::MAX) {
                if !std::mem::replace(&mut gone, true) {
                    // (Said first: to ask why may take half a minute, for Windows writes a report of its own meanwhile.)
                    crate::system::card_is_gone();
                    let told = super::crash::told(&self.device);
                    tracing::error!("PC renderer: nothing that was sent to the card comes back{told}");
                    // (As a rule a present fails first and says it. While the game waits for the card there is none.)
                    std::thread::sleep(Duration::from_secs(3));
                    crate::system::lost(&format!("nothing that was sent to the card comes back{told}"));
                }
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }
            let next = done.map(|d| d + 1);
            // SAFETY: fences and an event that live as long as `self`; as many values as fences. (It is set at once if one is there by now.)
            let asked = unsafe {
                self.device.SetEventOnMultipleFenceCompletion(
                    fences.as_ptr(),
                    next.as_ptr(),
                    QUEUES as u32,
                    D3D12_MULTIPLE_FENCE_WAIT_FLAG_ANY,
                    self.signals.wake.0,
                )
            };
            let limit = if asked.is_err() || self.signals.any_late() { LOOK } else { INFINITE };
            // SAFETY: as above.
            unsafe { WaitForSingleObject(self.signals.wake.0, limit) };
        }
    }

    /// Whether the card is through with every list that was begun before `when`, and none of those is still being written.
    pub(crate) fn through(&self, when: Instant) -> bool {
        lock(&self.pairs).iter().all(|p| !p.begun || p.since > when)
    }

    fn give_back(&self, pair: usize) {
        let kind = {
            let pair = &mut lock(&self.pairs)[pair];
            (pair.begun, pair.sent) = (false, false);
            self.counts.longest.fetch_max(pair.since.elapsed().as_micros() as u64, Relaxed);
            pair.kind
        };
        lock(&self.free[kind]).push(pair);
        *lock(&self.more.0) = true;
        self.more.1.notify_one();
    }

    fn give_back_batch(&self, kind: usize, pairs: &[usize]) {
        if pairs.is_empty() {
            return;
        }
        let mut longest = 0u64;
        {
            let mut all = lock(&self.pairs);
            for &pair in pairs {
                let p = &mut all[pair];
                debug_assert_eq!(p.kind, kind);
                (p.begun, p.sent) = (false, false);
                longest = longest.max(p.since.elapsed().as_micros() as u64);
            }
        }
        self.counts.longest.fetch_max(longest, Relaxed);
        lock(&self.free[kind]).extend_from_slice(pairs);
        *lock(&self.more.0) = true;
        self.more.1.notify_one();
    }

    /// Begins a pair anew that nobody uses.
    fn anew(&self, number: usize) -> Result<(), String> {
        let (allocator, list) = {
            let p = &lock(&self.pairs)[number];
            (p.allocator.clone(), p.list.clone())
        };
        // SAFETY: the card is through with them, and nobody else has them.
        unsafe {
            allocator.Reset().map_err(err("a list's memory again"))?;
            list.Reset(&allocator, None).map_err(err("a list again"))
        }
    }

    /// Begins those anew that are not, so far. `false`: the device is gone.
    pub(crate) fn all_ready(&self) -> bool {
        for (free, ready) in self.free.iter().zip(&self.ready) {
            loop {
                let Some(number) = lock(free).pop() else { break };
                if self.anew(number).is_err() {
                    // (Whoever wants one says what is wrong.)
                    lock(free).push(number);
                    return false;
                }
                lock(ready).push(number);
            }
        }
        true
    }

    /// Begins lists anew as soon as the card is through with them, until the process ends.
    pub(crate) fn make_ready(&self) {
        // SAFETY: this thread's own.
        let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) };
        while self.all_ready() {
            let mut more = lock(&self.more.0);
            while !std::mem::take(&mut *more) {
                more = self.more.1.wait(more).unwrap_or_else(|e| e.into_inner());
            }
        }
    }

    /// A list of ours that will not run.
    fn lost(&self, open: Open, how: &AtomicU64) {
        how.fetch_add(1, Relaxed);
        self.give_back(open.number);
    }

    /// What the engine's list had in it when it began anew.
    pub(crate) fn forgotten(&self, orders: Vec<Order>) {
        for order in orders {
            if let Order::Run(open) = order {
                self.lost(open, &self.counts.stale);
            }
        }
    }

    pub(crate) fn line(&self) -> String {
        let c = &self.counts;
        let n = |v: &AtomicU64| v.load(Relaxed);
        let all = |v: &[AtomicU64]| v.iter().map(|v| n(v).to_string()).collect::<Vec<_>>().join("+");
        let (open, oldest) = lock(&self.pairs).iter().filter(|p| p.begun).fold((0, Duration::ZERO), |(n, o), p| (n + 1, o.max(p.since.elapsed())));
        format!(
            "lists: {} run in {} calls, on the graphics queue and the four compute queues; {:.1} ms in those calls; {} signals; {} lists made, {} begun anew only \
             when wanted, {:.1} ms; the card was \
             through with one {} ms after its beginning at the latest since the last line, {open} are begun now, the oldest {} ms ago; {} \
             never ran because the engine's list began anew, {} had none to run in, {} of the wrong kind; {}; the engine's threads waited for a queue {} times \
             (over at once + soon + woken + not woken), {:.0} ms asleep in all",
            all(&c.ran),
            all(&c.calls),
            n(&c.microseconds) as f64 / 1000.0,
            n(&c.signals),
            lock(&self.pairs).len(),
            n(&c.unready),
            n(&c.waited) as f64 / 1000.0,
            c.longest.swap(0, Relaxed) / 1000,
            oldest.as_millis(),
            n(&c.stale),
            n(&c.nowhere),
            n(&c.wrong),
            self.signals.line(),
            all(&WAITS),
            n(&SLEPT) as f64 / 1000.0,
        )
    }
}

impl Lists for Submission {
    fn through(&self, when: Instant) -> bool {
        Submission::through(self, when)
    }

    fn open(&self, compute: bool) -> Result<Open, String> {
        let kind = usize::from(compute);
        let ready = lock(&self.ready[kind]).pop();
        let number = match ready {
            Some(number) => Some(number),
            None => {
                let number = lock(&self.free[kind]).pop();
                if let Some(number) = number {
                    let began = Instant::now();
                    self.anew(number)?;
                    self.counts.unready.fetch_add(1, Relaxed);
                    self.counts.waited.fetch_add(began.elapsed().as_micros() as u64, Relaxed);
                }
                number
            }
        };
        if let Some(number) = number {
            let p = &mut lock(&self.pairs)[number];
            (p.begun, p.since) = (true, Instant::now());
            return Ok(Open { list: p.list.clone(), number, name: 0, marks: Vec::new(), crumbs: Vec::new() });
        }
        let kind_of = [D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_COMMAND_LIST_TYPE_COMPUTE][kind];
        // SAFETY: plain creations.
        let (allocator, list) = unsafe {
            let allocator: ID3D12CommandAllocator = self.device.CreateCommandAllocator(kind_of).map_err(err("memory for a list"))?;
            let list: ID3D12GraphicsCommandList = self.device.CreateCommandList(0, kind_of, &allocator, None).map_err(err("a list"))?;
            (allocator, list.cast::<ID3D12GraphicsCommandList7>().map_err(err("a list that knows barriers"))?)
        };
        let mut pairs = lock(&self.pairs);
        pairs.push(Pair { allocator, list: list.clone(), kind, begun: true, sent: false, since: Instant::now() });
        Ok(Open { list, number: pairs.len() - 1, name: 0, marks: Vec::new(), crumbs: Vec::new() })
    }

    fn send(&self, open: Open, token: usize) {
        // SAFETY: the list a context of the engine's has open.
        match unsafe { objects::List::at(token) } {
            Some(list) => list.put(Order::Run(open)),
            None => self.lost(open, &self.counts.nowhere),
        }
    }

    fn waste(&self, open: Open) {
        self.give_back(open.number);
    }

    fn still(&self, f: &mut dyn FnMut()) -> Result<(), [usize; 2]> {
        let began = Instant::now();
        loop {
            {
                // (Whoever begins a list needs these.)
                let pairs = lock(&self.pairs);
                let sent = pairs.iter().filter(|p| p.begun && p.sent).count();
                let unsent = pairs.iter().filter(|p| p.begun).count() - sent;
                if unsent + sent == 0 {
                    f();
                    return Ok(());
                }
                if began.elapsed() >= if unsent != 0 { UNSENT } else { THROUGH } {
                    return Err([unsent, sent]);
                }
            }
            // (The thread that follows the queues gives them back.)
            std::thread::sleep(Duration::from_micros(200));
        }
    }
}

/// An event, given back in the end.
struct Event(HANDLE);

// SAFETY: a handle of the process, for any of its threads.
unsafe impl Send for Event {}
// SAFETY: as above.
unsafe impl Sync for Event {}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: ours.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// A word of the engine's, as the card has it.
struct Signal {
    fence: ID3D12Fence,
    /// Whether somebody signals the fence as the word is written: a queue, or [`Signals::told`].
    followed: bool,
    last: u64,
}

/// A word and its fence that do not say the same yet.
struct Late {
    address: u64,
    value: u64,
    fence: ID3D12Fence,
    /// The card writes it: the memory follows the fence. Else a queue waits for one that nobody was seen to write: the fence follows the memory.
    by_card: bool,
    /// The memory has come to it: what was written before goes to the card first ([`Mapper::copies_sent`]), and then the fence gets what the memory
    /// said before that. (By then it may say more, of what was written later.)
    behind: Option<(u64, u64)>,
}

/// The words the engine's queues wait for each other with, by address.
struct Signals {
    device: ID3D12Device,
    all: Mutex<HashMap<u64, Signal>>,
    late: Mutex<Vec<Late>>,
    any: AtomicBool,
    wake: Event,
    waits: AtomicU64,
    writes: AtomicU64,
    told: AtomicU64,
    /// Waits for words nobody was seen to write; writes of less than was there; words whose memory was gone.
    strange: AtomicU64,
    fell: AtomicU64,
    gone: AtomicU64,
}

impl Signals {
    fn new(device: &ID3D12Device) -> Result<Signals, String> {
        // SAFETY: a plain creation.
        let wake = Event(unsafe { CreateEventW(None, false, false, None) }.map_err(err("an event for our lists"))?);
        Ok(Signals {
            device: device.clone(),
            all: Mutex::default(),
            late: Mutex::default(),
            any: AtomicBool::new(false),
            wake,
            waits: AtomicU64::new(0),
            writes: AtomicU64::new(0),
            told: AtomicU64::new(0),
            strange: AtomicU64::new(0),
            fell: AtomicU64::new(0),
            gone: AtomicU64::new(0),
        })
    }

    /// The word's fence, for one who writes `value` or waits (`None`); and whether anybody was seen to write it (now, or before).
    fn fence(&self, address: u64, value: Option<u64>) -> Option<(ID3D12Fence, bool)> {
        let mut all = lock(&self.all);
        let s = match all.entry(address) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => {
                // SAFETY: a plain creation. (If it fails the device is gone, and the next call says it.)
                let fence = unsafe { self.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.ok()?;
                e.insert(Signal { fence, followed: false, last: 0 })
            }
        };
        if let Some(value) = value {
            if value < s.last {
                self.fell.fetch_add(1, Relaxed);
            }
            s.last = value;
            if !std::mem::replace(&mut s.followed, true) {
                // From now on it is signalled as it is written: nothing may set it to what the memory said some time ago.
                lock(&self.late).retain(|l| l.by_card || l.address != address);
            }
        }
        Some((s.fence.clone(), s.followed))
    }

    fn write(&self, queue: &ID3D12CommandQueue, address: u64, value: u64) {
        self.writes.fetch_add(1, Relaxed);
        let Some((fence, _)) = self.fence(address, Some(value)) else { return };
        // SAFETY: a fence that lives as long as `self`.
        let _ = unsafe { queue.Signal(&fence, value) };
        self.is_late(Late { address, value, fence, by_card: true, behind: None });
    }

    fn wait(&self, queue: &ID3D12CommandQueue, address: u64, value: u64) {
        self.waits.fetch_add(1, Relaxed);
        let Some((fence, followed)) = self.fence(address, None) else { return };
        // SAFETY: as above, and a plain query.
        let there = unsafe {
            let _ = queue.Wait(&fence, value);
            fence.GetCompletedValue() >= value
        };
        // (One that was set once and for all is waited for again and again.)
        if !followed && !there {
            self.strange.fetch_add(1, Relaxed);
            self.is_late(Late { address, value, fence, by_card: false, behind: None });
        }
    }

    /// (What the processor wrote before it says the word may still be on its way to the card: `mapper` has the word follow it.)
    fn told(&self, address: u64, value: u64, mapper: &Mapper) {
        self.told.fetch_add(1, Relaxed);
        let Some((fence, _)) = self.fence(address, Some(value)) else { return };
        if mapper.says(&fence, value) {
            return;
        }
        // SAFETY: as above.
        let _ = unsafe { fence.Signal(value) };
    }

    fn is_late(&self, l: Late) {
        lock(&self.late).push(l);
        if !self.any.swap(true, Release) {
            // SAFETY: ours.
            let _ = unsafe { SetEvent(self.wake.0) };
        }
    }

    fn any_late(&self) -> bool {
        self.any.load(Acquire)
    }

    /// Lets memory and fences say the same.
    fn look(&self, mapper: &Mapper) {
        if !self.any_late() {
            return;
        }
        let mut late = lock(&self.late);
        late.retain_mut(|l| {
            // SAFETY: a plain query.
            if l.by_card && unsafe { l.fence.GetCompletedValue() } < l.value {
                return true;
            }
            let Some(now) = word(l.address) else {
                self.gone.fetch_add(1, Relaxed);
                return false;
            };
            if l.by_card {
                // SAFETY: memory of the title's with a word its queues use, which is there.
                unsafe { AtomicU64::from_ptr(l.address as *mut u64) }.store(l.value, Release);
                labels::went("in memory", 0, l.address, l.value);
                return false;
            }
            // (Once it was seen to be there, the queue goes on, though the word may fall while the copies are on their way.)
            if now < l.value && l.behind.is_none() {
                return true;
            }
            let (n, said) = *l.behind.get_or_insert_with(|| (mapper.copies_sent(), now));
            if !mapper.is_there(n) {
                return true;
            }
            // SAFETY: nobody else signals it (see [`Self::fence`], which takes this lock).
            unsafe {
                // (Another wait for the same word may have brought it further.)
                if l.fence.GetCompletedValue() < said {
                    let _ = l.fence.Signal(said);
                }
            }
            false
        });
        self.any.store(!late.is_empty(), Release);
    }

    fn line(&self) -> String {
        let n = |v: &AtomicU64| v.load(Relaxed);
        format!(
            "{} words between the queues: {} waits, {} writes of the card's, {} of the processor's; {} waits for one nobody was seen to write, {} \
             writes of less than was there, {} words whose memory was gone",
            lock(&self.all).len(),
            n(&self.waits),
            n(&self.writes),
            n(&self.told),
            n(&self.strange),
            n(&self.fell),
            n(&self.gone),
        )
    }
}

#[cfg(test)]
#[path = "submit_tests.rs"]
mod tests;
