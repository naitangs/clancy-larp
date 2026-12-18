//! Per-build addresses in known title builds.
//!
//! Only per-build offsets live here (nothing of the title
//! itself). Every lookup checks the build's hash first.

/// First 16 hex digits of the BLAKE3 of the Series X 1.0.2.1 executable.
const BUILD_1_0_2_1: &str = "b99f876b74d4a77f";

/// The watchdog's heartbeat (title+0x71b6338): a time three of the title's
/// functions store there as it advances. The watchdog thread looks at it
/// once a second and ends the process when it has not changed for 30 looks
/// in a row, or when a section the title marked as GPU work has been open
/// for 300 s (the loop's first form only). The handler it calls decodes
/// "GPU Loc Sig" and writes 0x4d8bd421 to address 0: the kill the crash
/// reports show. Only the watchdog reads the heartbeat, and only to see
/// whether it changed, so a value written to it from outside counts as
/// the title advancing.
const HEARTBEAT: usize = 0x71b6338;

/// The address of the title's watchdog heartbeat ([`HEARTBEAT`]) in the
/// image at `base` whose original BLAKE3 is `hash`; `None` for another build.
pub fn watchdog_heartbeat(base: usize, hash: &blake3::Hash) -> Option<usize> {
    hash.to_hex().starts_with(BUILD_1_0_2_1).then_some(base + HEARTBEAT)
}

/// The watchdog's quit flag (bit 0 of the byte at title+0x71b6340): set,
/// its thread leaves before it counts (found in VIctory-NVIDIA #1428).
const WATCHDOG_QUIT: usize = 0x71b6340;

/// Where the watchdog kills the process (title+0x23cf683):
/// `mov dword ptr [0], 0x4d8bd421`.
const WATCHDOG_TRAP: usize = 0x23cf683;
const WATCHDOG_TRAP_BYTES: [u8; 11] = [0xc7, 0x04, 0x25, 0x00, 0x00, 0x00, 0x00, 0x21, 0xd4, 0x8b, 0x4d];

/// The address of the title's watchdog quit flag ([`WATCHDOG_QUIT`]) in the
/// image at `base` whose original BLAKE3 is `hash`, when the watchdog's trap
/// is where it was found; `None` for another build.
pub fn watchdog_quit_flag(base: usize, hash: &blake3::Hash) -> Option<usize> {
    if !hash.to_hex().starts_with(BUILD_1_0_2_1) {
        return None;
    }
    // SAFETY: inside the mapped image of the build the offsets were read
    // from; code is readable.
    let found = unsafe {
        std::slice::from_raw_parts((base + WATCHDOG_TRAP) as *const u8, WATCHDOG_TRAP_BYTES.len())
    };
    (found == WATCHDOG_TRAP_BYTES).then_some(base + WATCHDOG_QUIT)
}

/// A place where the title ends itself, with what is known of why and what
/// the user can do about it.
pub(crate) struct KnownEnd {
    /// Where in the title: `title+rva`, as the crash report's first line
    /// has it.
    pub rvas: &'static [usize],
    pub cause: &'static str,
    pub what_helps: &'static str,
}

/// The ends of 1.0.2.1 whose cause is known: the table of
/// `docs/troubleshooting-and-crashes.md` (section 3), one entry per heading
/// there, so the crash report can say it where the user reads the address.
/// A test holds the two to the same addresses.
const KNOWN_ENDS: &[KnownEnd] = &[
    KnownEnd {
        rvas: &[0x3e42541],
        cause: "the game folder has no data\\ttdb\\graphics\\ttdb_graphics.ttpf (34,411,776 bytes), so the title's lookup in the graphics texture database fails as it enters the world",
        what_helps: "restore that file from a complete game package, and check that the launcher's game folder is the complete one",
    },
    KnownEnd {
        rvas: &[0x247af2d],
        cause: "the title's check of its UI render-target pool, after `resolution` was set to an output size this build has no pool for",
        what_helps: "set Resolution in the launcher back to the default, or pick one of the sizes it lists",
    },
    KnownEnd {
        rvas: &[0x2473e88],
        cause: "the title's render-target alias pool is full: the render targets it needs at one step (rax) are more than the pool holds (rcx)",
        what_helps: "lower the render size (upscaler Quality or Balanced in the launcher), or turn Ultra quality off",
    },
    KnownEnd {
        rvas: &[0x2219650],
        cause: "when rdx and rdi are 0x882000: the Series S profile has no room for native 1920x1080 DLAA (`upscaler_mode = native`)",
        what_helps: "pick an upscaler mode other than native (Quality or Performance) in the launcher, or play as Series X",
    },
    KnownEnd {
        rvas: &[0x2237178, 0x2237320],
        cause: "the title could not mount its packages: appdata0.rpf is missing, damaged or renamed, or game_scarlett_master.exe is not in the folder of the .rpf files",
        what_helps: "keep game_scarlett_master.exe in the same folder as appdata0.rpf and the other .rpf files, and choose that folder in the launcher",
    },
    KnownEnd {
        rvas: &[0x1ce6e13, 0x29defb1],
        cause: "an extracted .rpf file may be smaller than expected or contain zeros at its expected size after an interrupted copy or extraction",
        what_helps: "compare the .rpf files with a fresh extraction from your verified original archive for the same build; compare size first, then SHA-256 if sizes match",
    },
    KnownEnd {
        rvas: &[0x4dcbc9d],
        cause: "the title could not set up the default playback device, went on without an audio output, and one of its audio command buffers filled",
        what_helps: "set Spatial sound on the playback device once (Windows Settings, System, Sound, the device), then start again; say so in a report if play.log has `hook: audio mix lock not patched`",
    },
    KnownEnd {
        rvas: &[0x2279daa],
        cause: "the title's own streaming deadlock check: it was paused for a scripted prestream while its stream pool was full, which happens when the pool's budget is far below what the title is sized for (6 GB and 8 GB cards, or a low `stream_budget`)",
        what_helps: "set Streaming budget to Automatic in the launcher (never below it); on 6 GB and 8 GB cards play as Series S and lower Texture detail instead",
    },
    KnownEnd {
        rvas: &[0x4da6315],
        cause: "the title could not read its own data: the drive the game is on stopped answering, or a game file is damaged (the read that failed is named below, and in play.log as `dstorage: request failed`)",
        what_helps: "if the drive stopped answering, check its cable or USB port and its health, or move the game to another drive; if a file is damaged, restore it from a complete game package, and test the PC's memory if it comes back",
    },
    KnownEnd {
        rvas: &[0x31f50, 0x3202c],
        cause: "the title's own assertion: a per-frame graphics pool ran out of room, at its top (+0x31f50) or at its bottom (+0x3202c); r12 is the pool, r14 its bottom (its top in the high half), r15 (top) or rsi (bottom) the side asked for",
        what_helps: "no known fix: send the report with play.log, naming the scene, the render size and the card's memory",
    },
    KnownEnd {
        rvas: &[0x5248f91],
        cause: "the title's own assertion: a pool of the objects its worker threads take was full; its allocator (+0x5248d70) reaches it when the free list's head is the empty mark 0x1fffe or the pool has no storage; rcx is the pool, eax the head",
        what_helps: "no known fix: send the report with play.log and how long the session ran",
    },
    KnownEnd {
        rvas: &[0x2215c35, WATCHDOG_TRAP],
        cause: "the game stood still for 30 s and its own watchdog closed it: while loading for the first time it is pipelines being compiled; during play it is usually the graphics card that stopped answering",
        what_helps: "while loading for the first time, start again: the pipelines compiled so far are kept. During play: keep Windows' default GPU timeout (the launcher's Support page), try textures one level lower and update the graphics driver. If it happens every time, send the report. CLANCY_STACKS_AT_KILL=1 shows what stood still; CLANCY_TITLE_WATCHDOG=0 tells the watchdog to quit",
    },
];

/// What is known of an end at `rva` in the image named `image` (the name
/// `PreparedImage::file_name` gives the title's copy, which carries its
/// build); `None` for another module, another build, or a place not in
/// [`KNOWN_ENDS`].
pub(crate) fn known_end(image: &str, rva: usize) -> Option<&'static KnownEnd> {
    if !is_1_0_2_1(image) {
        return None;
    }
    KNOWN_ENDS.iter().find(|end| end.rvas.contains(&rva))
}

/// Whether the module named `image` is the title's copy of build 1.0.2.1
/// (the name `PreparedImage::file_name` gives it, any case).
pub(crate) fn is_1_0_2_1(image: &str) -> bool {
    image
        .to_ascii_lowercase()
        .strip_prefix("clancy-image-")
        .and_then(|rest| rest.strip_suffix(".dll"))
        == Some(BUILD_1_0_2_1)
}

/// The title's script interpreter in 1.0.2.1, and the call the game makes
/// into a script with it, as far as the crash report and ending such a call
/// early need them.
///
/// The interpreter is one function (`.pdata` `0x3de2550..0x3de9bab`, entered
/// by a `jmp` at +0x3de2540) of which every opcode's handler is a piece. Past
/// its prologue (eight pushes, r15 first, and `sub rsp, 0x4d8`) `rsp` stays
/// its frame: it keeps the script thread it runs at `[rsp+0x58]` and that
/// thread's stack field at `[rsp+0x70]`; `rbp` is the thread in most handlers
/// but an operand in some. A thread: +0x10 a byte, 1 while it runs and 2 once
/// the function the game called has returned; +0x48 the current frame and
/// +0x50 the frame of the game's call (0x38 bytes a frame, pushed by
/// +0x3de2390: +0x10 the arguments, where the result goes, +0x20 the thread's
/// +0x70 before it); +0x70 the locals' end; +0x90 the stack's top. Each frame
/// pushed also adds one to the depth of a call list in the title's TLS block
/// (+0xf30, entries of 8 bytes at +0xb28, up to 0x80, then counted at +0xf34).
///
/// The game calls a script through a wrapper (+0x51860) that keeps the
/// thread's byte, sets 1 and puts the kept byte back after, and the function
/// it calls (+0x3de1f10) pushes the base frame, runs the interpreter and,
/// when the byte is then 2, takes the results from the stack above the
/// arguments (its r15, which the interpreter's first push keeps) and puts the
/// stack back. A function's last return writes its value at the base frame's
/// +0x10, sets the stack just above it, takes +0x70 from the frame, pops it,
/// takes one off the TLS depth, sets the byte to 2 and leaves by +0x3de7d66.
///
/// Opcodes that call (`+0x3de6e06`) or make an object (`+0x3de8760`) name a
/// method by a word: the class in the high byte, the method in the low one.
pub(crate) mod script {
    use std::ops::Range;

    /// Where `rsp` is the interpreter's frame: past the prologue, up to the padding.
    pub(crate) const BODY: Range<usize> = 0x3de256c..0x3de9bab;
    /// Slots of the interpreter's frame: the thread, its stack field, the
    /// caller's r15 (the first push), the interpreter's return address and,
    /// past it, the caller's own.
    pub(crate) const THREAD_SLOT: usize = 0x58;
    pub(crate) const STACK_SLOT: usize = 0x70;
    pub(crate) const R15_SLOT: usize = 0x510;
    pub(crate) const RETURN_SLOT: usize = 0x518;
    pub(crate) const CALLED_FROM: usize = 0x3de2054;
    /// The caller's seven pushes and 0x30, past the interpreter's return address.
    pub(crate) const WRAPPER_SLOT: usize = 0x588;
    pub(crate) const WRAPPER_RETURN: usize = 0x5188f;
    /// A thread's fields.
    pub(crate) const STATE: usize = 0x10;
    pub(crate) const RUNNING: u8 = 1;
    pub(crate) const RETURNED: u8 = 2;
    pub(crate) const FRAME: usize = 0x48;
    pub(crate) const BASE_FRAME: usize = 0x50;
    pub(crate) const LOCALS: usize = 0x70;
    pub(crate) const STACK: usize = 0x90;
    /// A frame: its size, where the result goes, the thread's +0x70 before it.
    pub(crate) const FRAME_SIZE: usize = 0x38;
    pub(crate) const FRAME_ARGUMENTS: usize = 0x10;
    pub(crate) const FRAME_LOCALS: usize = 0x20;
    /// The TLS block's call list (the block of the title's TLS slot 0).
    pub(crate) const TLS_CALLS: usize = 0xb28;
    pub(crate) const TLS_DEPTH: usize = 0xf30;
    pub(crate) const TLS_OVERFLOW: usize = 0xf34;
    pub(crate) const TLS_MAX_DEPTH: i32 = 0x80;
    /// Where the interpreter leaves after the byte was set to 2.
    pub(crate) const EXIT: usize = 0x3de7d66;
    /// The title's code all this was read from: where, and its bytes.
    pub(crate) const CODE: &[(usize, &[u8])] = &[
        // cmp byte ptr [rcx+0x10], 1: a thread runs while its byte is 1
        (0x3de256c, &[0x80, 0x79, 0x10, 0x01]),
        // lea r13, [rbp+0x90]
        (0x3de25d0, &[0x4c, 0x8d, 0xad, 0x90, 0x00, 0x00, 0x00]),
        // mov [rsp+0x58], rbp; mov [rsp+0x70], r13
        (0x3de25e1, &[0x48, 0x89, 0x6c, 0x24, 0x58, 0x4c, 0x89, 0x6c, 0x24, 0x70]),
        // return of one value: its slot is the frame's +0x10 ...
        (0x3de6d1e, &[0x48, 0x8b, 0x45, 0x48, 0x48, 0x8b, 0x8d, 0x90, 0x00, 0x00, 0x00, 0x48, 0x8b, 0x40, 0x10, 0x48, 0x8b, 0x49, 0xf8, 0x48, 0x89, 0x08, 0x48, 0x8b, 0x45, 0x48, 0x48, 0x8b, 0x48, 0x10]),
        // ... the stack after it, +0x70 from the frame's +0x20, the frame popped, the base frame compared
        (0x3de6d3c, &[0x48, 0x83, 0xc1, 0x08, 0x48, 0x89, 0x8d, 0x90, 0x00, 0x00, 0x00, 0x48, 0x8b, 0x48, 0x20, 0x48, 0x89, 0x4d, 0x70, 0x48, 0x8d, 0x48, 0xc8, 0x48, 0x3b, 0x45, 0x50, 0x48, 0x89, 0x4d, 0x48]),
        // the last return: the depth of the TLS call list (+0xf30) ...
        (0x3de7c5e, &[0x65, 0x48, 0x8b, 0x04, 0x25, 0x58, 0x00, 0x00, 0x00, 0x48, 0x8b, 0x00, 0x48, 0x63, 0x80, 0x30, 0x0f, 0x00, 0x00]),
        // ... its entry cleared ...
        (0x3de7ca2, &[0x48, 0xc7, 0x84, 0xc1, 0x28, 0x0b, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]),
        // ... the overflow count (+0xf34) ...
        (0x3de7cfd, &[0x8b, 0x80, 0x34, 0x0f, 0x00, 0x00]),
        // ... one of the two taken down, the thread's byte set to 2, the exit
        (0x3de7d5e, &[0xff, 0xc8, 0x89, 0x01, 0xc6, 0x45, 0x10, 0x02, 0xc5, 0xf8, 0x77, 0xe8, 0x92, 0x9d, 0x88, 0xfc]),
        // the exit's epilogue: r15 was pushed first
        (0x3de7d6e, &[0xc5, 0xf8, 0x28, 0xb4, 0x24, 0xc0, 0x04, 0x00, 0x00, 0x48, 0x81, 0xc4, 0xd8, 0x04, 0x00, 0x00, 0x5b, 0x5d, 0x5f, 0x5e, 0x41, 0x5c, 0x41, 0x5d, 0x41, 0x5e, 0x41, 0x5f, 0xc3]),
        // the padding after the interpreter
        (0x3de9bab, &[0xcc]),
        // the caller: seven pushes and sub rsp, 0x30
        (0x3de1f10, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x30]),
        // it pushes the base frame and keeps it at thread+0x50
        (0x3de2021, &[0xe8, 0x6a, 0x03, 0x00, 0x00, 0x48, 0x8b, 0x46, 0x48, 0x48, 0x8b, 0x5e, 0x50, 0x48, 0x89, 0xf1, 0x48, 0x89, 0x46, 0x50]),
        // call the interpreter
        (0x3de204f, &[0xe8, 0xec, 0x04, 0x00, 0x00]),
        // results: the stack above r15, when the byte is 2
        (0x3de205f, &[0x48, 0x8b, 0x86, 0x90, 0x00, 0x00, 0x00, 0x4c, 0x29, 0xf8, 0x74, 0x35, 0x80, 0x7e, 0x10, 0x02, 0x75, 0x2f]),
        // the frame push: +0x10 the stack, +0x18 and +0x20 the old +0x70
        (0x3de23c9, &[0x48, 0x8b, 0x83, 0x90, 0x00, 0x00, 0x00, 0x48, 0x89, 0x41, 0x10, 0x48, 0x8b, 0x43, 0x70, 0x48, 0x89, 0x41, 0x18, 0x48, 0x89, 0x41, 0x20]),
        // add qword ptr [rbx+0x70], 0x20
        (0x3de23ec, &[0x48, 0x83, 0x43, 0x70, 0x20]),
        // the TLS call list: depth + 1
        (0x3de24a8, &[0x65, 0x48, 0x8b, 0x14, 0x25, 0x58, 0x00, 0x00, 0x00, 0x8d, 0x48, 0x01, 0x48, 0x8b, 0x12, 0x89, 0x8a, 0x30, 0x0f, 0x00, 0x00]),
        // the wrapper keeps the byte and sets 1 ...
        (0x51872, &[0x8a, 0x5e, 0x10, 0xc6, 0x46, 0x10, 0x01]),
        // ... calls the thread, puts the byte back
        (0x51888, &[0x41, 0xff, 0x92, 0x88, 0x00, 0x00, 0x00, 0x88, 0x5e, 0x10]),
    ];

    /// `mov edx, [rdx]`: the opcode that reads a 32-bit field through the
    /// address on top of the script's stack. Issues of the videogame mission
    /// (#426 and its eight duplicates) fault here reading 0x2c: the field at
    /// +0x24 of an object that is null. The four opcodes before it (the
    /// same bytes in every report) store a call's result in a field of the
    /// running object, read it back and take that field's address. The call
    /// is class 2's method 3 with that field and an object of class 2 just
    /// made from one of the function's arguments and a constant of the
    /// program: `this.f = method3(this.f, new class2(argument, constant))`.
    pub(crate) const NULL_FIELD_LOAD: usize = 0x3de5030;
    /// The class table: 0x88 bytes a class, +0x28 its methods (32 bytes
    /// each; +0x15 the count of arguments). Class 2 is one of the engine's
    /// own, made at start by the title's code (`+0x3decd53`, 13 methods
    /// described by `+0x5db31c0`): a path, a list of 24-byte parts (two
    /// u32 and 16 bytes) at +0x10. Its method 3 (`+0x1565380`, the work in
    /// `+0x1565460`) looks for the second path at the end of the first and
    /// gives the first without it: null when the first is null or the two
    /// are equal, the first itself when it is not found.
    pub(crate) const CLASSES: usize = 0xabc3cb0;
    pub(crate) const CLASS_SIZE: usize = 0x88;
    /// The functions of each class: 16 bytes a class (u32 room, u32 count,
    /// the address of an array of 8-byte entries the call opcode calls).
    pub(crate) const FUNCTIONS: usize = 0x98c41e0;
    /// The class and methods of [`NULL_FIELD_LOAD`]'s call.
    pub(crate) const NULL_CALL_CLASS: usize = 2;
    pub(crate) const NULL_CALL_METHODS: [usize; 2] = [0, 3];
}

/// The title's test of one entity in a search of the entities near a place,
/// in 1.0.2.1 (`+0x4aad3a0`). The closest-vehicle native's loop calls it at
/// +0x4ab3863 and three other searches at +0x4aad2f8, +0x4aad346 and
/// +0x4aad833; each only tests `al` after the call.
///
/// After its filters it looks up the entity's model (`[entity+0x9c]`, by
/// +0x4eb3780) into r14 and r15 (r15 then +0x40), and the loop over the
/// model's parts starts at +0x4aad563 by reading `[r14+8]`. r14 does not
/// change in that loop. A model the lookup does not know gives 0: a read of
/// address 8 on the loop's first pass. The function's own "no match"
/// (+0x4aad5e9: `xor ebp, ebp; mov eax, ebp`, then the epilogue) is where
/// its filters leave for an entity that does not fit, and `rsp` at
/// +0x4aad563 is the one that epilogue expects: past the prologue (eight
/// pushes, `sub rsp, 0x78`) nothing pushes, pops or saves an xmm register,
/// and nothing between is taken that would need giving back.
pub(crate) mod entity {
    /// The read of the model's field, and the address it faults on when the model is none.
    pub(crate) const MODEL_READ: usize = 0x4aad563;
    pub(crate) const MODEL_FIELD: usize = 0x8;
    /// The function's own "no match".
    pub(crate) const NO_MATCH: usize = 0x4aad5e9;
    /// The title's code all this was read from: where, and its bytes.
    pub(crate) const CODE: &[(usize, &[u8])] = &[
        // eight pushes and sub rsp, 0x78
        (0x4aad3a0, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x78]),
        // call (the model lookup); mov r15, rax; mov r14, rax
        (0x4aad519, &[0xe8, 0x62, 0x62, 0x40, 0x00, 0x49, 0x89, 0xc7, 0x49, 0x89, 0xc6]),
        // mov rcx, [r14+8]; call (the count of the model's parts)
        (0x4aad563, &[0x49, 0x8b, 0x4e, 0x08, 0xe8, 0x14, 0x8d, 0x30, 0x00]),
        // inc ebx; jmp back to the read: the loop
        (0x4aad5c6, &[0xff, 0xc3, 0xeb, 0x99]),
        // xor ebp, ebp; mov eax, ebp; add rsp, 0x78; the eight pops; ret
        (
            0x4aad5e9,
            &[0x31, 0xed, 0x89, 0xe8, 0x48, 0x83, 0xc4, 0x78, 0x5b, 0x5d, 0x5f, 0x5e, 0x41, 0x5c, 0x41, 0x5d, 0x41, 0x5e, 0x41, 0x5f, 0xc3],
        ),
        // the closest-vehicle native's loop: call the test; test al, al; je
        (0x4ab3863, &[0xe8, 0x38, 0x9b, 0xff, 0xff, 0x84, 0xc0, 0x74, 0x15]),
    ];
}

#[cfg(test)]
mod tests {
    use super::*;

    const IMAGE: &str = "clancy-image-b99f876b74d4a77f.dll";

    #[test]
    fn a_known_end_is_found_by_the_title_image_and_address() {
        let end = known_end(IMAGE, 0x2279daa).expect("the streaming deadlock check");
        assert!(end.cause.contains("streaming deadlock check"));
        assert!(end.what_helps.contains("Streaming budget"));
        // Both addresses of one heading give the same entry.
        let boot = known_end(IMAGE, 0x1ce6e13).unwrap();
        assert!(std::ptr::eq(boot, known_end(IMAGE, 0x29defb1).unwrap()));
        assert!(boot.cause.contains("smaller than expected"));
        assert!(boot.cause.contains("zeros at its expected size"));
        assert!(boot.what_helps.contains("verified original archive for the same build"));
        assert!(boot.what_helps.contains("compare size first, then SHA-256"));
        // Windows hands the file name back as the disk has it.
        assert!(known_end("CLANCY-IMAGE-B99F876B74D4A77F.DLL", WATCHDOG_TRAP).is_some());
    }

    #[test]
    fn the_watchdog_end_says_what_the_launcher_says() {
        // The launcher's hint for this end (`hint_load_crash`, texts/en.txt) names the same
        // causes and steps: first-load pipelines, a card that stopped answering during play,
        // Windows' GPU timeout, textures, the driver.
        for rva in [0x2215c35, WATCHDOG_TRAP] {
            let end = known_end(IMAGE, rva).expect("the watchdog");
            assert!(end.cause.contains("stood still for 30 s and its own watchdog closed it"));
            assert!(end.cause.contains("pipelines being compiled"));
            assert!(end.cause.contains("graphics card that stopped answering"));
            assert!(!end.cause.contains("slow disk"));
            assert!(end.what_helps.contains("start again"));
            assert!(end.what_helps.contains("Windows' default GPU timeout"));
            assert!(end.what_helps.contains("textures one level lower"));
            assert!(end.what_helps.contains("update the graphics driver"));
            assert!(end.what_helps.contains("send the report"));
        }
        let hint = include_str!("../../../apps/clancy-launcher/texts/en.txt")
            .lines()
            .find_map(|l| l.strip_prefix("hint_load_crash = "))
            .expect("the launcher's hint");
        for words in [
            "stood still for 30 s and its own watchdog closed it",
            "pipelines being compiled",
            "graphics card that stopped answering",
            "Windows' default GPU timeout",
            "textures one level lower",
            "update the graphics driver",
            "send the report",
        ] {
            assert!(hint.contains(words), "the launcher's hint_load_crash no longer says {words:?}");
        }
    }

    #[test]
    fn another_module_build_or_address_is_not_known() {
        // The same number in a module of ours, or in the host's, is not the title's.
        assert!(known_end("clancy.exe", 0x2279daa).is_none());
        assert!(known_end("ntdll.dll", 0x2279daa).is_none());
        // Another build of the title has other code there.
        assert!(known_end("clancy-image-0000000000000000.dll", 0x2279daa).is_none());
        assert!(known_end("clancy-image-b99f876b74d4a77f.dll.bak", 0x2279daa).is_none());
        // An address beside a known one.
        assert!(known_end(IMAGE, 0x2279dab).is_none());
        assert!(known_end(IMAGE, 0).is_none());
    }

    #[test]
    fn every_entry_says_a_cause_and_what_helps_once_per_address() {
        let mut seen = Vec::new();
        for end in KNOWN_ENDS {
            assert!(!end.rvas.is_empty());
            assert!(!end.cause.is_empty() && !end.what_helps.is_empty());
            for rva in end.rvas {
                assert!(!seen.contains(rva), "{rva:#x} is listed twice");
                seen.push(*rva);
            }
        }
    }

    /// The addresses in the headings of section 3 of the troubleshooting
    /// page (`### `+0x3e42541` — ...`, with `or` between two).
    fn documented() -> Vec<usize> {
        let page = include_str!("../../../docs/troubleshooting-and-crashes.md");
        let mut rvas = Vec::new();
        for heading in page.lines().filter(|l| l.starts_with("### `+0x")) {
            let title = heading.split('\u{2014}').next().unwrap();
            for part in title.split('`').filter_map(|p| p.strip_prefix("+0x")) {
                rvas.push(usize::from_str_radix(part, 16).expect(heading));
            }
        }
        rvas
    }

    #[test]
    fn the_table_and_the_troubleshooting_page_name_the_same_addresses() {
        let mut documented = documented();
        let mut known: Vec<usize> = KNOWN_ENDS
            .iter()
            .flat_map(|end| end.rvas.iter().copied())
            .collect();
        documented.sort_unstable();
        known.sort_unstable();
        assert!(
            documented.len() >= 12,
            "the page's headings were not read: {documented:x?}"
        );
        assert_eq!(
            known, documented,
            "an address is in KNOWN_ENDS or in docs/troubleshooting-and-crashes.md (section 3) but not in both"
        );
    }
}
