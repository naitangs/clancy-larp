//! The engine's side against a stand-in for its program: the memory these functions use, their beginnings as the program has them, and in the
//! place of every function they call one that notes what it was told and does the little that matters here.

use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};

use super::*;
use crate::pad::PadState;

/// Past the last place these functions look at.
const SIZE: usize = 0xAAE_0000;
/// The first pad object, and where the stand-in keeps that object's table of functions and somebody's wish to be told of pads.
const PAD: usize = 0x9AB_1CE0;
const FUNCTIONS: usize = 0x9A0_0000;
const TOLD_OF_PADS: usize = 0x100_0000;

/// What the engine's functions were told.
#[derive(Clone, Debug, PartialEq)]
enum Told {
    Prepare,
    Room(u32),
    Users(usize, usize),
    UsersEnd(usize, u8),
    Pad(u32, [u8; 32], usize),
    There(u32),
    Button(u32, bool),
    Trigger(u32, f32, f32, f32),
    Left(f32, f32),
    Right(f32, f32),
    Shaking(u32),
    Rest,
    Tell(usize, u32),
}
use Told::*;

static TOLD: Mutex<Vec<Told>> = Mutex::new(Vec::new());

fn note(what: Told) {
    TOLD.lock().unwrap_or_else(PoisonError::into_inner).push(what);
}

fn told() -> Vec<Told> {
    std::mem::take(&mut *TOLD.lock().unwrap_or_else(PoisonError::into_inner))
}

mod engine_side {
    use super::*;

    pub(super) extern "system" fn prepare(_: Object) {
        note(Prepare);
    }
    pub(super) extern "system" fn room(_: Object, count: u32) {
        note(Room(count));
    }
    pub(super) extern "system" fn users() -> usize {
        0x55
    }
    pub(super) unsafe extern "system" fn users_begin(users: usize, _: Object, heard_by: usize, token: Object) {
        note(Users(users, heard_by - at(0)));
        unsafe { token.cast::<usize>().write(0x77) }
    }
    pub(super) extern "system" fn users_end(token: usize, wait: u8) {
        note(UsersEnd(token, wait));
    }
    pub(super) unsafe extern "system" fn pad_changed(_: Object, entry: *mut Entry, status: u32) {
        unsafe { note(Pad(status, (*entry).name, (*entry).device)) }
    }
    pub(super) unsafe extern "system" fn slot(book: Object, number: u32) -> *const Slot {
        let slot = unsafe { book.add(0x2A8 + number as usize * 0xA0) } as *const Slot;
        if unsafe { (*slot).pads } != 0 { slot } else { std::ptr::null() }
    }
    pub(super) unsafe extern "system" fn is_one(entry: *const Entry) -> bool {
        unsafe { (*entry).name != [0; 32] }
    }
    pub(super) unsafe extern "system" fn make(entry: *mut Entry, device: usize) {
        unsafe { entry.write(Entry { name: [0; 32], device, lock: [0; 0x20] }) }
    }
    pub(super) unsafe extern "system" fn copy(to: *mut Entry, from: *const Entry) {
        unsafe { to.copy_from_nonoverlapping(from, 1) }
    }
    pub(super) unsafe extern "system" fn none(entry: *mut Entry) {
        unsafe { make(entry, 0) }
    }
    /// The list of the stand-in is a number and the first bytes of the names.
    pub(super) unsafe extern "system" fn add(list: *mut u8, entry: *const Entry) {
        unsafe {
            let count = list.read();
            list.add(1 + usize::from(count)).write((*entry).name[0]);
            list.write(count + 1);
        }
    }
    pub(super) unsafe extern "system" fn there(pad: Object, there: u32) {
        note(There(there));
        unsafe { pad.add(0x45C).write(there as u8) }
    }
    pub(super) unsafe extern "system" fn button(pad: Object, number: u32, down: u32) {
        note(Button(number, down != 0));
        if down != 0 {
            unsafe { *pad.add(0x4A8).cast::<u32>() |= 1 << number }
        }
    }
    pub(super) extern "system" fn trigger(_: Object, number: u32, pull: f32, rest: f32, end: f32) {
        note(Trigger(number, pull, rest, end));
    }
    pub(super) extern "system" fn left(_: Object, x: f32, y: f32) {
        note(Left(x, y));
    }
    pub(super) extern "system" fn right(_: Object, x: f32, y: f32) {
        note(Right(x, y));
    }
    pub(super) extern "system" fn setting(value: f32, over: f32) -> f32 {
        if over < 0.0 { value } else { over }
    }
    pub(super) unsafe extern "system" fn shaking(pad: Object, shaking: u32) {
        note(Shaking(shaking));
        unsafe {
            if pad.add(0x45F).replace(shaking as u8) != shaking as u8 {
                pad.add(0x460).write(1);
            }
        }
    }
    pub(super) unsafe extern "system" fn rest_low(pad: Object, _: u8) {
        unsafe { pad.add(0x494).cast::<f32>().write(0.0) }
    }
    pub(super) unsafe extern "system" fn rest_high(pad: Object, _: u8) {
        unsafe { pad.add(0x490).cast::<f32>().write(0.0) }
    }
    pub(super) extern "system" fn rest(_: Object) {
        note(Rest);
    }
    pub(super) extern "system" fn tell(whom: usize, there: u32) {
        note(Tell(whom, there));
    }
    pub(super) extern "system" fn tell_nobody(there: u32) {
        note(Tell(0, there));
    }
}

/// Room as large as the program's, of which a page is there only once something is put on it.
struct StandIn {
    base: usize,
}

impl StandIn {
    fn empty() -> Self {
        // SAFETY: room of our own.
        let base = unsafe { VirtualAlloc(std::ptr::null(), SIZE, MEM_RESERVE, PAGE_EXECUTE_READWRITE) } as usize;
        assert_ne!(base, 0);
        let program = Self { base };
        for Replaced { rva, entry, .. } in replaced() {
            program.put(rva, entry);
        }
        program.put(UNUSED_CALL.0, &UNUSED_CALL.1);
        program
    }

    fn put(&self, rva: usize, bytes: &[u8]) {
        assert!(rva + bytes.len() <= SIZE);
        // SAFETY: inside our room.
        unsafe {
            let at = self.base + rva;
            assert!(!VirtualAlloc(at as _, bytes.len(), MEM_COMMIT, PAGE_EXECUTE_READWRITE).is_null());
            (at as *mut u8).copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
        }
    }

    /// Has the function at `rva` be `ours`.
    fn function(&self, rva: usize, ours: usize) {
        let mut code = [0x48, 0xB8, 0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0xE0]; // mov rax, ours; jmp rax
        code[2..10].copy_from_slice(&ours.to_le_bytes());
        self.put(rva, &code);
    }

    fn bytes(&self, rva: usize, count: usize) -> Vec<u8> {
        // SAFETY: only asked for what was put there.
        unsafe { std::slice::from_raw_parts((self.base + rva) as *const u8, count) }.to_vec()
    }
}

/// The stand-in with everything in its place, ours too. One test at a time has it, and finds the book and the pad empty.
fn program() -> MutexGuard<'static, StandIn> {
    static PROGRAM: LazyLock<Mutex<StandIn>> = LazyLock::new(|| {
        let program = StandIn::empty();
        for (rva, ours) in [
            (BOOK_PREPARE.rva, engine_side::prepare as *const () as usize),
            (BOOK_REMEMBERED_ROOM.rva, engine_side::room as *const () as usize),
            (USERS.rva, engine_side::users as *const () as usize),
            (USERS_BEGIN.rva, engine_side::users_begin as *const () as usize),
            (USERS_END.rva, engine_side::users_end as *const () as usize),
            (BOOK_PAD_CHANGED.rva, engine_side::pad_changed as *const () as usize),
            (BOOK_SLOT.rva, engine_side::slot as *const () as usize),
            (ENTRY_IS_ONE.rva, engine_side::is_one as *const () as usize),
            (ENTRY_MAKE.rva, engine_side::make as *const () as usize),
            (ENTRY_COPY.rva, engine_side::copy as *const () as usize),
            (ENTRY_NONE.rva, engine_side::none as *const () as usize),
            (LIST_ADD.rva, engine_side::add as *const () as usize),
            (PAD_SET_THERE.rva, engine_side::there as *const () as usize),
            (PAD_SET_BUTTON.rva, engine_side::button as *const () as usize),
            (PAD_SET_TRIGGER.rva, engine_side::trigger as *const () as usize),
            (PAD_SET_LEFT_STICK.rva, engine_side::left as *const () as usize),
            (PAD_SET_RIGHT_STICK.rva, engine_side::right as *const () as usize),
            (PAD_SETTING.rva, engine_side::setting as *const () as usize),
            (PAD_SET_SHAKING.rva, engine_side::shaking as *const () as usize),
            (PAD_REST_LOW.rva, engine_side::rest_low as *const () as usize),
            (PAD_REST_HIGH.rva, engine_side::rest_high as *const () as usize),
        ] {
            program.function(rva, ours);
        }
        program.put(FUNCTIONS + field::REST, &(engine_side::rest as *const () as usize).to_le_bytes());
        program.put(KEY_TABLES, &[0; 0x400]);
        program.put(SETTINGS, &[0; 16]);
        // SAFETY: the stand-in has the program's beginnings, and nothing runs in it.
        unsafe { install(program.base) }.unwrap();
        Mutex::new(program)
    });
    let program = PROGRAM.lock().unwrap_or_else(PoisonError::into_inner);
    program.put(BOOK, &[0; 0x670]);
    program.put(TELL_WHOM, &[0; 16]);
    program.put(PAD, &[0; 0x4B0]);
    program.put(PAD, &(program.base + FUNCTIONS).to_le_bytes());
    told();
    program
}

fn entry(first: u8) -> Entry {
    let mut name = [0; 32];
    name[0] = first;
    Entry { name, device: 0, lock: [0; 0x20] }
}

impl StandIn {
    /// Calls the function at `rva` as the engine does, so through the jump that was put there.
    fn call<A, R>(&self, rva: usize, argument: A) -> R {
        // SAFETY: the functions called so have one argument, or none and do not mind it.
        unsafe { std::mem::transmute::<usize, unsafe extern "system" fn(A) -> R>(self.base + rva)(argument) }
    }

    fn at(&self, rva: usize) -> Object {
        (self.base + rva) as Object
    }

    /// Gives the first player our pad.
    fn give_pad(&self) {
        static OURS: Entry = Entry { name: NAME, device: 0, lock: [0; 0x20] };
        self.put(BOOK + 0x2A8 + 0x24, &1u32.to_le_bytes());
        self.put(BOOK + 0x2A8 + 0x28, &(&raw const OURS as usize).to_le_bytes());
    }

    /// The first pad object's update, and what it told the engine.
    fn update(&self) -> Vec<Told> {
        self.call::<_, ()>(0x7A_4150, self.at(PAD));
        told()
    }

    fn float(&self, rva: usize) -> f32 {
        f32::from_le_bytes(self.bytes(rva, 4).try_into().unwrap())
    }
}

#[test]
fn another_program_is_not_touched() {
    for spoilt in replaced().iter().map(|f| f.rva + f.entry.len() - 1).chain([UNUSED_CALL.0 + 1]) {
        let program = StandIn::empty();
        let other = program.bytes(spoilt, 1)[0] ^ 1;
        program.put(spoilt, &[other]);
        let before: Vec<_> = replaced().iter().map(|f| program.bytes(f.rva, f.entry.len())).collect();
        // SAFETY: nothing runs in it.
        let refused = unsafe { install(program.base) }.unwrap_err();
        assert!(refused.contains("other code"), "{refused}");
        let after: Vec<_> = replaced().iter().map(|f| program.bytes(f.rva, f.entry.len())).collect();
        assert!(before == after && program.bytes(UNUSED_CALL.0, 5) != UNUSED_CALL.2);
    }
}

/// A mod with a thread of its own may be quicker than we are.
#[test]
fn a_mods_hook_that_was_there_first_gives_way() {
    if !crate::alone("clancy_native_input::engine::tests::a_mods_hook_that_was_there_first_gives_way", &[]) {
        return;
    }
    const PAD_UPDATE: usize = 0x7A_4150;
    for theirs in [&[0xE9, 0x10, 0x20, 0x30, 0x40][..], &[0xFF, 0x25, 0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8]] {
        let program = StandIn::empty();
        program.put(PAD_UPDATE, theirs);
        // SAFETY: nothing runs in it.
        unsafe { install(program.base) }.unwrap();
        for Replaced { rva, entry, .. } in replaced() {
            let is = program.bytes(rva, entry.len());
            assert!(is[0] == 0xE9 && is[5..].iter().all(|&b| b == 0xCC) && !is.starts_with(theirs), "+{rva:x}: {is:02x?}");
        }
        assert_eq!(program.bytes(UNUSED_CALL.0, 5), UNUSED_CALL.2);
    }
}

#[test]
fn the_book_begins_with_one_pad_and_listens_to_the_users() {
    let program = program();
    assert_eq!(program.bytes(UNUSED_CALL.0, 5), UNUSED_CALL.2);
    program.put(BOOK + 0x662, &[9]);
    program.call::<_, ()>(0x592_57E0, program.at(BOOK));
    assert_eq!(told(), [Prepare, Room(4), Users(0x55, ON_USER), Pad(1, NAME, 0)]);
    assert_eq!(program.bytes(BOOK + 0x662, 1), [0]);
    program.call::<_, ()>(0x221_1010, program.at(BOOK));
    assert_eq!(told(), [UsersEnd(0x77, 1)]);
    // It keeps the room it has if that is enough.
    program.put(BOOK + 0x5B8, &4u32.to_le_bytes());
    program.call::<_, ()>(0x592_57E0, program.at(BOOK));
    assert!(!told().contains(&Room(4)));
}

#[test]
fn every_entry_there_is_a_gamepad() {
    let program = program();
    let entries = [entry(1), entry(0), entry(3)];
    let mut list = [0u8; 8];
    type Keep = unsafe extern "system" fn(u32, *const Entry, *mut u8);
    // SAFETY: as the engine calls it.
    let keep: Keep = unsafe { std::mem::transmute(program.base + 0x29_90A0) };
    unsafe { keep(3, entries.as_ptr(), list.as_mut_ptr()) };
    assert_eq!(list[..3], [2, 1, 3]);
    unsafe { keep(0, std::ptr::null(), list.as_mut_ptr()) };
    assert_eq!(list[0], 2);
}

#[test]
fn a_free_pad_that_is_pressed_is_found() {
    let program = program();
    type Pressed = unsafe extern "system" fn(Object, *mut Entry, u32, *const Entry) -> *mut Entry;
    // SAFETY: as the engine calls it.
    let pressed: Pressed = unsafe { std::mem::transmute(program.base + 0x6A_ECE0) };
    let entries = [entry(0), entry(7)];
    let look = |count| {
        let mut found = entry(9);
        let answer = unsafe { pressed(program.at(BOOK), &mut found, count, entries.as_ptr()) };
        assert!(std::ptr::eq(answer, &found));
        found.name[0]
    };
    let show = |buttons, left_x| frame::show(PadState { buttons, left_x, ..PadState::REST });
    // Any button, while the engine waits for any.
    program.put(BOOK + 0x661, &[1]);
    for (buttons, found) in [(pad::X, 7), (0, 0)] {
        show(buttons, 0.0);
        assert_eq!(look(2), found);
        assert_eq!(look(1), 0, "an empty entry is no pad");
        assert_eq!(look(0), 0);
    }
    // Else one that was let go, whatever else the pad does meanwhile.
    program.put(BOOK + 0x661, &[0]);
    show(pad::A, 0.0);
    assert_eq!(look(2), 0);
    show(pad::Y, 0.0);
    assert_eq!(look(2), 7);
    show(0, 0.0);
    assert_eq!(look(2), 7);
    show(0, 0.5);
    assert_eq!(look(2), 0);
}

#[test]
fn a_player_without_a_pad_reads_nothing() {
    let program = program();
    frame::show(PadState { buttons: pad::A, ..PadState::REST });
    program.put(PAD + 0x30, &5u32.to_le_bytes());
    assert_eq!(program.update(), [There(0), Rest]);
    assert_eq!(program.bytes(PAD + 0x30, 8), [0, 0, 0, 0, 5, 0, 0, 0]);
}

#[test]
fn the_engine_reads_buttons_triggers_and_sticks() {
    let program = program();
    program.give_pad();
    // The parts of each trigger that do not count: the second of each pair overrides the first, unless it is below zero.
    for (rva, part) in [(0x270, 0.1f32), (0x480, -1.0), (0x398, 0.2), (0x488, 0.3), (0x304, 0.4), (0x484, 0.0), (0x42C, 0.5), (0x48C, -1.0)] {
        program.put(PAD + rva, &part.to_le_bytes());
    }
    let read = PadState {
        buttons: 0,
        left_trigger: 0.25,
        right_trigger: 1.0,
        left_x: 0.5,
        left_y: 0.75,
        right_x: -0.25,
        right_y: -1.0,
    };
    for (number, button) in BUTTONS {
        frame::show(PadState { buttons: button, ..read });
        program.put(PAD + 0x4A8, &[0; 4]);
        let told = program.update();
        assert_eq!(told[0], There(1));
        let buttons: Vec<_> = told[1..15].to_vec();
        assert_eq!(buttons, BUTTONS.map(|(other, _)| Button(other, other == number)));
        assert_eq!(told[15..], [
            Trigger(0, 0.25, 0.1, 0.3),
            Trigger(1, 1.0, 0.0, 0.5),
            // The engine counts down as positive.
            Left(0.5, -0.75),
            Right(-0.25, 1.0),
        ]);
        assert_eq!(program.bytes(PAD + 0x30, 4), (1u32 << number).to_le_bytes());
    }
    // The buttons in the engine's order are those of the console's pad, each once.
    let all = BUTTONS.iter().fold(0, |all, (_, button)| all | button);
    assert_eq!((all, BUTTONS.len()), (0x3FFF, 14));
}

#[test]
fn whoever_wants_to_know_is_told_when_a_pad_comes_and_leaves() {
    let program = program();
    program.function(TOLD_OF_PADS, engine_side::tell as *const () as usize);
    program.function(TOLD_OF_PADS + 0x10, engine_side::tell_nobody as *const () as usize);
    let tells = || program.update().into_iter().filter(|told| matches!(told, Tell(..))).collect::<Vec<_>>();
    program.put(TELL, &(program.base + TOLD_OF_PADS).to_le_bytes());
    program.put(TELL_WHOM, &0x99usize.to_le_bytes());
    assert_eq!(tells(), []);
    program.give_pad();
    assert_eq!(tells(), [Tell(0x99, 1)]);
    assert_eq!(tells(), []);
    program.put(TELL, &(program.base + TOLD_OF_PADS + 0x10).to_le_bytes());
    program.put(TELL_WHOM, &0usize.to_le_bytes());
    program.put(BOOK + 0x2A8 + 0x24, &0u32.to_le_bytes());
    assert_eq!(tells(), [Tell(0, 0)]);
    assert_eq!(tells(), []);
}

#[test]
fn both_motors_turn_as_the_engine_says_and_stop() {
    let program = program();
    let speeds = || rumble::wanted_speeds();
    // The engine's levels for one frame, and whether the pad must hear of it.
    let want = |low: f32, high: f32, changed: u8| {
        program.put(PAD + 0x494, &low.to_le_bytes());
        program.put(PAD + 0x490, &high.to_le_bytes());
        program.put(PAD + 0x460, &[changed]);
        program.update();
        assert_eq!((program.float(PAD + 0x494), program.float(PAD + 0x490)), (0.0, 0.0), "the next frame says it anew");
        assert_eq!(program.bytes(PAD + 0x460, 1), [0]);
    };
    rumble::set(0.0, 0.0);
    program.put(PAD + 0x46C, &[1]);
    // No pad in the player's hands: nothing is told.
    want(1.0, 1.0, 1);
    assert_eq!(speeds(), (0, 0));
    program.give_pad();
    want(1.0, 0.0, 1);
    assert_eq!(speeds(), (0xFFFF, 0));
    want(0.0, 0.5, 1);
    assert_eq!(speeds(), (0, 0x7FFF));
    want(0.0, 0.25, 0);
    assert_eq!(speeds(), (0, 0x7FFF), "it was no change to hear of");
    want(3.0, -1.0, 1);
    assert_eq!(speeds(), (0xFFFF, 0));
    // Nothing asked for is a change of its own.
    want(0.0, 0.0, 0);
    assert_eq!(speeds(), (0, 0));
    want(1.0, 1.0, 1);
    assert_eq!(speeds(), (0xFFFF, 0xFFFF));
    program.call::<_, ()>(0x53_98D0, program.at(PAD));
    assert_eq!(speeds(), (0, 0));
}

#[test]
fn the_kind_of_pad_and_the_number_of_keyboards() {
    let program = program();
    assert_eq!(program.call::<_, u32>(0x29_8EE0, program.at(PAD)), 5);
    assert_eq!(program.call::<_, u32>(0x43A_16F0, 0), 1);
    program.call::<_, ()>(0x43A_0F00, 0);
}

#[test]
fn the_keys_are_put_beside_those_that_hold_and_then_hold() {
    let program = program();
    let holds = || u32::from_le_bytes(program.bytes(KEY_TABLE, 4).try_into().unwrap());
    let table = |number: u32| program.bytes(KEY_TABLES + number as usize * 0x100, 0x100);
    let down = |keys: &[u8]| {
        let mut table = vec![0; 0x100];
        keys.iter().for_each(|&key| table[usize::from(key)] = 0x80);
        table
    };
    let first = holds();
    assert!(first < 2);
    // SAFETY: the stand-in's tables.
    unsafe { put_keys([b'W', 0xA0, 0x0C].into_iter().collect()) };
    assert_eq!(holds(), first ^ 1);
    assert_eq!(table(first ^ 1), down(&[b'W', 0xA0, 0x65]));
    let before = table(first ^ 1);
    unsafe { put_keys((*b"S").into_iter().collect()) };
    assert_eq!((holds(), table(first)), (first, down(b"S")));
    assert_eq!(table(first ^ 1), before, "whoever reads the old table still reads it whole");
    unsafe { put_keys(Keys::default()) };
    assert_eq!(table(first ^ 1), down(&[]));
    // The whole way, as the engine calls it. This program has no window in front, so no key is the game's.
    program.call::<_, ()>(0x43A_1C30, 0);
    assert_eq!((holds(), table(first)), (first, down(&[])));
}

#[test]
fn the_players_strength_is_read_once_there_are_settings() {
    let program = program();
    // SAFETY: the stand-in's settings.
    let strength = || unsafe { strength() };
    assert_eq!(strength(), None);
    let mut manager = vec![0u8; STRENGTH + 4];
    manager[STRENGTH] = 7;
    let mut holder = [0usize; 2];
    program.put(SETTINGS, &(holder.as_ptr() as usize).to_le_bytes());
    assert_eq!(strength(), None);
    holder[1] = manager.as_ptr() as usize;
    std::hint::black_box(&holder);
    assert_eq!(strength(), Some(7));
    program.put(SETTINGS, &[0; 8]);
}

/// What TrueKeys puts in the place of the engine's functions gets the pad once it is there; until then, and without a call there, the engine's own do.
#[test]
fn truekeys_gets_the_pad_the_engine_would_have_got() {
    if !crate::alone(concat!(module_path!(), "::truekeys_gets_the_pad_the_engine_would_have_got"), &[]) {
        return;
    }
    let call_to = |site: usize, function: usize| {
        let mut code = [0xE8; 5];
        code[1..].copy_from_slice(&(function as i32 - (site as i32 + 5)).to_le_bytes());
        code
    };
    assert_eq!(called(0x5000, call_to(0x5000, 0x1000)), Some(0x1000));
    assert_eq!(called(0x1000, [0x90, 0, 0, 0, 0]), None);

    let program = program();
    program.give_pad();
    for (rva, part) in [(0x270, 0.0f32), (0x480, -1.0), (0x398, 1.0), (0x488, -1.0), (0x304, 0.0), (0x484, -1.0), (0x42C, 1.0), (0x48C, -1.0)] {
        program.put(PAD + rva, &part.to_le_bytes());
    }
    frame::show(PadState { buttons: pad::A, left_trigger: 0.25, right_trigger: 1.0, left_x: 0.5, left_y: 0.75, right_x: -0.25, right_y: -1.0 });
    let own = program.update();

    // Its functions: the button it presses itself, and nothing of the rest.
    const ITS: usize = 0x110_0000;
    extern "system" fn button(pad: Object, number: u32, _: u32) {
        // SAFETY: the engine's function, as it is called.
        unsafe { PAD_SET_BUTTON.get()(pad, number, u32::from(number == 2)) }
    }
    extern "system" fn trigger(_: Object, number: u32, _: f32, _: f32, end: f32) {
        note(Trigger(number, -1.0, 0.0, end));
    }
    extern "system" fn left(_: Object, _: f32, _: f32) {
        note(Left(0.0, 0.0));
    }
    extern "system" fn right(_: Object, _: f32, _: f32) {
        note(Right(0.0, 0.0));
    }
    let its = [button as *const () as usize, trigger as *const () as usize, trigger as *const () as usize, left as *const () as usize, right as *const () as usize];
    for (i, ((site, _), its)) in PAD_CALLS.into_iter().zip(its).enumerate() {
        program.function(ITS + i * 0x20, its);
        program.put(site, &call_to(site, ITS + i * 0x20));
    }
    // Without the word that it is there nobody looks at those calls.
    assert!(!look_for_truekeys_pads());
    assert_eq!(program.update(), own);
    crate::leave_controls_to_truekeys();
    assert!(crate::library::controls_are_a_mods() && look_for_truekeys_pads());
    let told = program.update();
    assert_eq!(told[1..15].to_vec(), BUTTONS.map(|(number, _)| Button(number, number == 2)));
    assert_eq!(told[15..], [Trigger(0, -1.0, 0.0, 1.0), Trigger(1, -1.0, 0.0, 1.0), Left(0.0, 0.0), Right(0.0, 0.0)]);
    // It could not change them.
    for (site, function) in PAD_CALLS {
        program.put(site, &call_to(site, function));
    }
    assert!(!look_for_truekeys_pads());
    assert_eq!(program.update(), own);
}
