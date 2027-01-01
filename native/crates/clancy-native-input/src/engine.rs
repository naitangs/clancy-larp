//! The engine's own functions that asked the console's controller library, answered here.
//!
//! The engine keeps a book of the pads (who holds which, which are free), four pad objects that read the pads of one player each, and a
//! keyboard. The book stays the engine's. It is given one entry, the pad that all pads, keys and mouse of this PC are together: it has a name and
//! no device behind it, which the engine's own code copes with everywhere. Replaced are the functions that would have asked a device, so nothing
//! of the engine's comes near the library any more. Mods still ask for it ([`crate::library`]).
//!
//! What they answer was read as the frame began ([`crate::frame`]): the keyboard is the first thing the engine asks for in a frame.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Once;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::{Acquire, Relaxed, Release}};

use crate::keys::Keys;
use crate::pad;
use crate::{feedback, frame, rumble, vibration};

/// Where the program is mapped.
static BASE: AtomicUsize = AtomicUsize::new(0);

fn at(rva: usize) -> usize {
    BASE.load(Relaxed) + rva
}

/// One of the engine's functions, as it is called.
macro_rules! engine {
    ($($(#[$doc:meta])* $name:ident($($arg:ty),*) $(-> $out:ty)? = $rva:literal;)*) => {
        $($(#[$doc])* const $name: Call<unsafe extern "system" fn($($arg),*) $(-> $out)?> = Call { rva: $rva, kind: std::marker::PhantomData };)*
    };
}

struct Call<F> {
    rva: usize,
    kind: std::marker::PhantomData<F>,
}

impl<F: Copy> Call<F> {
    fn get(&self) -> F {
        const { assert!(size_of::<F>() == size_of::<usize>()) }
        let address = at(self.rva);
        // SAFETY: only the table below makes these, each with the signature its function has in the program whose bytes `install` compared.
        unsafe { std::mem::transmute_copy(&address) }
    }
}

pub(crate) mod ps5_speed_limiter;

type Object = *mut u8;

engine! {
    // The book.
    BOOK_PREPARE(Object) = 0x592_5920;
    BOOK_REMEMBERED_ROOM(Object, u32) = 0x592_59E0;
    /// The service that says when the user changes, and how one begins and ends listening to it.
    USERS() -> usize = 0x592_5880;
    USERS_BEGIN(usize, Object, usize, Object) = 0x55D_CD58;
    USERS_END(usize, u8) = 0x55D_E904;
    /// A pad came (1) or left (0).
    BOOK_PAD_CHANGED(Object, *mut Entry, u32) = 0x221_1DA0;
    BOOK_SLOT(Object, u32) -> *const Slot = 0x29_9030;
    ENTRY_IS_ONE(*const Entry) -> bool = 0x6A_EC10;
    ENTRY_MAKE(*mut Entry, usize) = 0x221_1D10;
    ENTRY_COPY(*mut Entry, *const Entry) = 0x221_1310;
    ENTRY_NONE(*mut Entry) = 0x6A_EF40;
    LIST_ADD(*mut u8, *const Entry) = 0x221_16B0;
    // A pad object.
    PAD_SET_THERE(Object, u32) = 0x1BC_F170;
    PAD_SET_BUTTON(Object, u32, u32) = 0x439_EEB0;
    /// A trigger: how far it is pulled, and the parts at its rest and at its end that do not count.
    PAD_SET_TRIGGER(Object, u32, f32, f32, f32) = 0x439_EEF0;
    PAD_SET_LEFT_STICK(Object, f32, f32) = 0x1F_EC90;
    PAD_SET_RIGHT_STICK(Object, f32, f32) = 0x20C_D2B0;
    /// A setting, or what overrides it unless that is below zero.
    PAD_SETTING(f32, f32) -> f32 = 0x1F_ED20;
    PAD_SET_SHAKING(Object, u32) = 0x53_8E30;
    /// The level of a motor to zero; 1: that is a change the pad must hear of.
    PAD_REST_LOW(Object, u8) = 0x439_EE30;
    PAD_REST_HIGH(Object, u8) = 0x439_EE50;
}

/// What the user service calls when the user changes.
const ON_USER: usize = 0x221_1C80;
/// The book.
const BOOK: usize = 0x9AB_3020;
/// Somebody the engine tells when a pad object finds or loses its pad: the function, and what it wants with it.
const TELL: usize = 0x9AB_1CD8;
const TELL_WHOM: usize = 0x9AB_1CD0;
/// The two key tables, of 256 bytes each, and which of them holds.
const KEY_TABLES: usize = 0x9AB_17E8;
const KEY_TABLE: usize = 0x9AB_1AE8;
/// The settings' manager is the second word of what this points to.
const SETTINGS: usize = 0xAAD_3CE0;
/// "Vibration & Haptics Strength" in the manager, 0 to 10.
const STRENGTH: usize = 0xA78;

/// An entry of the book: a pad's name, the device behind it (none here), and a lock the engine takes to read them.
#[repr(C, align(8))]
struct Entry {
    name: [u8; 32],
    device: usize,
    lock: [u8; 0x20],
}
const _: () = assert!(size_of::<Entry>() == 0x48);

/// A slot of the book: a player and the pads in his hands.
#[repr(C)]
struct Slot {
    _user: [u8; 0x24],
    pads: u32,
    entries: *const Entry,
}
const _: () = assert!(std::mem::offset_of!(Slot, entries) == 0x28);

/// The name of our pad. Any would do that is not empty.
const NAME: [u8; 32] = {
    let mut name = [0; 32];
    (name[0], name[1], name[2], name[3], name[31]) = (b'l', b'a', b'r', b'p', 1);
    name
};

// Where a pad object keeps what is read here.
mod field {
    pub(super) const TOLD_THERE: usize = 0x28;
    pub(super) const SLOT: usize = 0x2C;
    pub(super) const BUTTONS: usize = 0x30;
    pub(super) const BUTTONS_BEFORE: usize = 0x34;
    /// For each trigger the part at its rest that does not count and what overrides that, and the same for its end.
    pub(super) const TRIGGER_PARTS: [[usize; 4]; 2] = [[0x270, 0x480, 0x398, 0x488], [0x304, 0x484, 0x42C, 0x48C]];
    pub(super) const THERE: usize = 0x45C;
    pub(super) const SHAKE_CHANGED: usize = 0x460;
    pub(super) const CAN_SHAKE: usize = 0x46C;
    pub(super) const HIGH_MOTOR: usize = 0x490;
    pub(super) const LOW_MOTOR: usize = 0x494;
    pub(super) const STICKS: usize = 0x498;
    pub(super) const PRESSED: usize = 0x4A8;
    /// In its table of functions: puts everything to rest.
    pub(super) const REST: usize = 0x70;
}

/// The engine's numbers for the buttons, in the order it is told of them.
const BUTTONS: [(u32, u32); 14] = [
    (2, pad::LEFT_SHOULDER),
    (3, pad::RIGHT_SHOULDER),
    (4, pad::Y),
    (5, pad::B),
    (6, pad::A),
    (7, pad::X),
    (8, pad::VIEW),
    (9, pad::LEFT_STICK),
    (0xA, pad::RIGHT_STICK),
    (0xB, pad::MENU),
    (0xC, pad::UP),
    (0xD, pad::RIGHT),
    (0xE, pad::DOWN),
    (0xF, pad::LEFT),
];

/// The book begins: it prepares itself, listens to the user service, and is given our pad.
unsafe extern "system" fn begin_book(book: Object) {
    // SAFETY: what the engine's function did with its own object, up to the library.
    unsafe {
        BOOK_PREPARE.get()(book);
        book.add(0x662).write(0);
        let remembered = book.add(0x5B8);
        if remembered.cast::<u32>().read() <= 3 {
            BOOK_REMEMBERED_ROOM.get()(remembered, 4);
        }
        USERS_BEGIN.get()(USERS.get()(), book, at(ON_USER), book.add(0x550));
        let mut entry = std::mem::MaybeUninit::<Entry>::uninit();
        ENTRY_MAKE.get()(entry.as_mut_ptr(), 0);
        (*entry.as_mut_ptr()).name = NAME;
        BOOK_PAD_CHANGED.get()(book, entry.as_mut_ptr(), 1);
    }
}

/// The book ends: it no longer listens to the user service. What it holds goes with it.
unsafe extern "system" fn end_book(book: Object) {
    // SAFETY: the engine's own object; the token is the one its beginning was given.
    unsafe { USERS_END.get()(book.add(0x550).cast::<usize>().read(), 1) }
}

/// Which of `count` entries are gamepads: every one there is.
unsafe extern "system" fn keep_gamepads(count: u32, entries: *const Entry, out: *mut u8) {
    for i in 0..count as usize {
        // SAFETY: the engine's list of so many entries, and its list for the answer.
        unsafe {
            let entry = entries.add(i);
            if ENTRY_IS_ONE.get()(entry) {
                LIST_ADD.get()(out, entry);
            }
        }
    }
}

/// The first of the free pads that was pressed or let go, for the engine to give to a player; an empty entry without one.
unsafe extern "system" fn pressed_free_pad(book: Object, out: *mut Entry, count: u32, entries: *const Entry) -> *mut Entry {
    let read = frame::shown();
    let buttons = read.pad.buttons;
    // SAFETY: the engine's book, its list of so many entries, and its room for one.
    unsafe {
        let pressed = if book.add(0x661).read() != 0 {
            buttons != 0
        } else {
            // Let go; the triangle, or Y, may be down still.
            read.before != buttons && buttons & !pad::Y == 0
        };
        let found = (0..count as usize).map(|i| entries.add(i)).find(|&entry| pressed && ENTRY_IS_ONE.get()(entry));
        match found {
            Some(entry) => ENTRY_COPY.get()(out, entry),
            None => ENTRY_NONE.get()(out),
        }
    }
    out
}

/// Whether the player of pad object `pad` holds a pad.
///
/// # Safety
/// `pad` is one of the engine's four.
unsafe fn has_pad(pad: Object) -> bool {
    // SAFETY: the engine's own object and book. A slot is one of the book's, which stay where they are.
    unsafe {
        let slot = BOOK_SLOT.get()(at(BOOK) as Object, pad.add(field::SLOT).cast::<u32>().read());
        !slot.is_null() && (0..(*slot).pads as usize).any(|i| ENTRY_IS_ONE.get()((*slot).entries.add(i)))
    }
}

/// The calls in the engine's own update of a pad that TrueKeys turns to itself, one for each function (the other thirteen buttons' go where the first
/// does), and the function each has in the program.
const PAD_CALLS: [(usize, usize); 5] =
    [(0x7A_4339, PAD_SET_BUTTON.rva), (0x7A_4494, PAD_SET_TRIGGER.rva), (0x7A_44DD, PAD_SET_TRIGGER.rva), (0x7A_4671, PAD_SET_LEFT_STICK.rva), (0x7A_4689, PAD_SET_RIGHT_STICK.rva)];
/// Places in that list. (The second trigger is behind the first.)
const BUTTON: usize = 0;
const TRIGGER: usize = 1;
const LEFT: usize = 3;
const RIGHT: usize = 4;
/// Where TrueKeys has them go (0: where they went).
static TURNED: [AtomicUsize; 5] = [const { AtomicUsize::new(0) }; 5];

/// Where the call (`E8`) `code` at `address` goes; `None` if it is none.
fn called(address: usize, code: [u8; 5]) -> Option<usize> {
    let [0xE8, distance @ ..] = code else { return None };
    Some(address.wrapping_add(5).wrapping_add_signed(i32::from_le_bytes(distance) as isize))
}

/// Looks where those calls go. TrueKeys changes them with its first step in the game: to call right after that, on the same thread, so that nobody
/// reads them half written. Whether one is changed.
pub fn look_for_truekeys_pads() -> bool {
    if !crate::library::truekeys() || BASE.load(Relaxed) == 0 {
        return false;
    }
    let mut any = false;
    for (turned, (site, own)) in TURNED.iter().zip(PAD_CALLS) {
        // SAFETY: five bytes of the mapped program's code.
        let code = unsafe { (at(site) as *const [u8; 5]).read_unaligned() };
        let to = called(at(site), code).filter(|&to| to != at(own)).unwrap_or(0);
        any |= to != 0;
        turned.store(to, Release);
    }
    if any {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| tracing::info!("pads: TrueKeys has the pad before the game"));
    }
    any
}

/// `function`, or what TrueKeys has put in its place at `call`. [`update_pad`] stands in for the function those calls are in: without this TrueKeys never saw a
/// pad, and could press none of its buttons.
///
/// # Safety
/// `call` is a place in [`PAD_CALLS`] with this function.
unsafe fn through<F: Copy>(function: Call<F>, call: usize) -> F {
    const { assert!(size_of::<F>() == size_of::<usize>()) }
    match TURNED[call].load(Acquire) {
        0 => function.get(),
        // SAFETY: what a mod put in the place of that function, with its signature.
        to => unsafe { std::mem::transmute_copy(&to) },
    }
}

/// A pad object reads its pad, once a frame, and has it shake.
unsafe extern "system" fn update_pad(pad: Object) {
    // SAFETY: one of the engine's four pad objects, on the engine's thread for them; the fields and calls are those of its own function.
    unsafe {
        let word = |offset: usize| pad.add(offset).cast::<u32>();
        let level = |offset: usize| pad.add(offset).cast::<f32>().read();
        word(field::BUTTONS_BEFORE).write(word(field::BUTTONS).read());
        word(field::BUTTONS).write(0);

        let there = has_pad(pad);
        PAD_SET_THERE.get()(pad, there.into());
        let tell = *(at(TELL) as *const usize);
        if tell != 0 && pad.add(field::TOLD_THERE).read() != u8::from(there) {
            let whom = *(at(TELL_WHOM) as *const usize);
            if whom != 0 {
                std::mem::transmute::<usize, unsafe extern "system" fn(usize, u32)>(tell)(whom, there.into());
            } else {
                std::mem::transmute::<usize, unsafe extern "system" fn(u32)>(tell)(there.into());
            }
            pad.add(field::TOLD_THERE).write(there.into());
        }

        if there {
            let shown = frame::shown();
            let read = shown.pad;
            let set_button = through(PAD_SET_BUTTON, BUTTON);
            for (number, button) in BUTTONS {
                set_button(pad, number, read.buttons & button);
            }
            for (number, pull) in [read.left_trigger, read.right_trigger].into_iter().enumerate() {
                let [rest, rest_over, end, end_over] = field::TRIGGER_PARTS[number].map(level);
                let (rest, end) = (PAD_SETTING.get()(rest, rest_over), PAD_SETTING.get()(end, end_over));
                through(PAD_SET_TRIGGER, TRIGGER + number)(pad, number as u32, pull, rest, end);
            }
            let sticks = [read.left_x, -read.left_y, read.right_x, -read.right_y];
            pad.add(field::STICKS).cast::<[f32; 4]>().write_unaligned(sticks);
        }

        // The engine sets the motors' levels anew in every frame that wants them, and says when the pad must hear of it.
        if pad.add(field::CAN_SHAKE).read() == 1 {
            let shaking = [field::HIGH_MOTOR, field::LOW_MOTOR].into_iter().any(|motor| level(motor).abs() >= 1e-6);
            PAD_SET_SHAKING.get()(pad, shaking.into());
            if pad.add(field::SHAKE_CHANGED).read() == 1 {
                pad.add(field::SHAKE_CHANGED).write(0);
                if there {
                    // (Its two trigger levels are zero in the engine's own code.)
                    let [low, high, ..] = vibration::game_levels([level(field::LOW_MOTOR), level(field::HIGH_MOTOR), 0.0, 0.0]);
                    rumble::set(low, high);
                }
            }
            PAD_REST_LOW.get()(pad, 0);
            PAD_REST_HIGH.get()(pad, 0);
        }

        if pad.add(field::THERE).read() == 1 {
            word(field::BUTTONS).write(word(field::PRESSED).read());
            let sticks = [0, 4, 8, 12].map(|at| level(field::STICKS + at));
            through(PAD_SET_LEFT_STICK, LEFT)(pad, sticks[0], sticks[1]);
            through(PAD_SET_RIGHT_STICK, RIGHT)(pad, sticks[2], sticks[3]);
        } else {
            let functions = pad.cast::<usize>().read();
            let rest = *((functions + field::REST) as *const usize);
            std::mem::transmute::<usize, unsafe extern "system" fn(Object)>(rest)(pad);
        }
    }
}

/// A pad object has its pad stop shaking.
unsafe extern "system" fn stop_shaking(pad: Object) {
    // SAFETY: one of the engine's four pad objects.
    if unsafe { has_pad(pad) } {
        rumble::set(0.0, 0.0);
    }
}

/// Which kind of pad: the newest of the console's own, the one with every effect. The engine picks its pictures of a pad by it, and what
/// is on the screen instead is chosen in [`crate::prompts`].
extern "system" fn kind_of_pad(_pad: Object) -> u32 {
    5
}

/// The keyboard's beginning and its library. Its tables are empty already.
extern "system" fn begin_keyboards() {}

/// How many keyboards there are.
extern "system" fn keyboards() -> u32 {
    1
}

/// The first thing of a frame: everything is read, and the keys are put where the engine looks for them.
unsafe extern "system" fn read_keyboards() {
    let keys = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the engine's memory, which its own thread may read here.
        if let Some(strength) = unsafe { strength() } {
            feedback::set_strength(strength);
        }
        frame::next()
    }))
    .unwrap_or_else(|_| {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| tracing::error!("input: a frame could not be read; in such a frame nothing is pressed"));
        frame::nothing()
    });
    // SAFETY: on the engine's thread for the keyboard.
    unsafe { put_keys(keys) }
}

/// Shows the engine the keys that are down.
///
/// # Safety
/// On the one thread that does so.
unsafe fn put_keys(keys: Keys) {
    // SAFETY: the engine's two tables and its number of the one that holds. Only this function writes them, and the engine's readers take the
    // number first; so the other table is filled, then the number says so.
    unsafe {
        let holds = AtomicU32::from_ptr(at(KEY_TABLE) as *mut u32);
        let next = (holds.load(Relaxed) ^ 1) & 1;
        let table = (at(KEY_TABLES) as *mut [u8; 256]).add(next as usize);
        let mut down = [0; 256];
        for key in keys.iter() {
            down[usize::from(key_number(key))] = 0x80;
        }
        table.write(down);
        holds.store(next, std::sync::atomic::Ordering::Release);
    }
}

/// The engine's number for a virtual key. It has its own for the pad of digits, of which only the middle one differs when the digits are off.
fn key_number(vk: u8) -> u8 {
    if vk == 0x0C { 0x65 } else { vk }
}

/// The strength the player set for the pad's effects, once there are settings.
///
/// # Safety
/// On the thread that may read the engine's settings.
unsafe fn strength() -> Option<u32> {
    // SAFETY: the holder and the manager are made once and stay; before that the words are null.
    unsafe {
        let holder = (*(at(SETTINGS) as *const *const usize)).as_ref()? as *const usize;
        let manager = (*holder.add(1) as *const u8).as_ref()? as *const u8;
        Some(manager.add(STRENGTH).cast::<u32>().read())
    }
}

/// A function of the engine's that one of ours replaces.
pub(crate) struct Replaced {
    pub(crate) rva: usize,
    /// The whole instructions it begins with.
    pub(crate) entry: &'static [u8],
    ours: usize,
}

pub(crate) fn replaced() -> [Replaced; 10] {
    let function = |rva, entry, ours| Replaced { rva, entry, ours };
    [
        function(0x592_57E0, b"\x56\x48\x83\xEC\x40\x48\x89\xCE\xE8\x33\x01\x00\x00", begin_book as *const () as usize),
        function(0x221_1010, b"\x56\x48\x83\xEC\x20\x48\x89\xCE\xE8\x83\x48\x71\x03", end_book as *const () as usize),
        function(0x29_90A0, b"\x41\x57\x41\x56\x56\x57\x53\x48\x83\xEC\x30", keep_gamepads as *const () as usize),
        function(0x6A_ECE0, b"\x41\x57\x41\x56\x41\x55\x41\x54\x56\x57\x55\x53\x48\x83\xEC\x78", pressed_free_pad as *const () as usize),
        function(0x7A_4150, b"\x41\x57\x41\x56\x41\x55\x41\x54\x56\x57\x55\x53\x48\x81\xEC\xF8\x00\x00\x00", update_pad as *const () as usize),
        function(0x53_98D0, b"\x41\x57\x41\x56\x41\x54\x56\x57\x53\x48\x81\xEC\x98\x00\x00\x00", stop_shaking as *const () as usize),
        function(0x29_8EE0, b"\x41\x57\x41\x56\x56\x57\x55\x53\x48\x81\xEC\x88\x00\x00\x00", kind_of_pad as *const () as usize),
        function(0x43A_0F00, b"\x56\x57\x48\x83\xEC\x48\x48\x8D\x0D\x5B\x0C\x71\x05", begin_keyboards as *const () as usize),
        function(0x43A_1C30, b"\x41\x57\x41\x56\x41\x55\x41\x54\x56\x57\x55\x53\x48\x81\xEC\x48\x0C\x00\x00", read_keyboards as *const () as usize),
        function(0x43A_16F0, b"\x56\x48\x83\xEC\x20\x48\x8D\x0D\x6C\x04\x71\x05", keyboards as *const () as usize),
    ]
}

/// The input's beginning calls for the library and does nothing with the answer: that call goes.
pub(crate) const UNUSED_CALL: (usize, [u8; 5], [u8; 5]) = (0x43A_0EC4, [0xE8, 0xD7, 0x49, 0x58, 0x01], [0x0F, 0x1F, 0x44, 0x00, 0x00]);

/// Puts ours in the place of the engine's: all of them, or none. A mod's hook that was there first goes: ours needs nothing of what is there, and a mod
/// whose thread was slower builds on ours as it would on the engine's.
///
/// # Safety
/// `base` is where the program is mapped, and nothing of it runs yet.
pub(crate) unsafe fn install(base: usize) -> Result<(), String> {
    let functions = replaced();
    let (unused, call, nothing) = UNUSED_CALL;
    let known = functions.iter().map(|f| (f.rva, f.entry)).chain([(unused, &call[..])]);
    for (rva, bytes) in known {
        // SAFETY: inside the mapped program.
        if unsafe { std::slice::from_raw_parts((base + rva) as *const u8, bytes.len()) } != bytes
            && (rva == unused || !unsafe { clancy_native_loader::hooked_at(base + rva, bytes) })
        {
            return Err(format!("the game has other code for controllers and keyboards at +{rva:x}, most likely a mod's: start without mods, then put them back a few at a time"));
        }
    }
    BASE.store(base, Relaxed);
    for Replaced { rva, entry, ours } in functions {
        // SAFETY: a function's beginning, by the bytes just compared; ours has its signature, read in its disassembly.
        if let Some(was) = unsafe { clancy_native_loader::take(base + rva, entry, ours) }.map_err(|why| format!("+{rva:x}: {why}"))? {
            tracing::warn!("a mod's hook on the game's controllers and keyboards at +{rva:x} was there before ours and is gone ({was:02x?}): that mod may not see them");
        }
    }
    // SAFETY: the call, by its bytes, becomes an instruction as long that does nothing.
    unsafe { clancy_native_loader::patch(base + unused, &call, &nothing) }.map_err(|why| format!("+{unused:x}: {why}"))
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
