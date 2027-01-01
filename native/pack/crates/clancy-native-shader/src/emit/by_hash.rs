//! Rules for single programs, keyed by hash: what the general forms cannot give a program, and
//! what in its console code justifies the exception. The title is never updated, so a program's
//! code never changes and a rule here is for good. A rule belongs here when only that program
//! needs it; what many programs need is a rule of the translation itself.
//!
//! Three kinds of rule, each with the key available where it is consulted:
//!
//! - Replaced code ([`CODE`]): a stretch of the program's GFX10 code is swapped for other
//!   GFX10 code before the program is decoded (a program may have several such stretches),
//!   on a host of 32-lane waves or on every host as the rule says ([`replace_code`],
//!   consulted from [`crate::native::NativeProgram::patched_code`], which every translation
//!   path builds its IR from). What follows – IR, structurisation, lowering – then treats the
//!   program like any other. The key is the length and FNV-1a of the code, the only bytes
//!   that path holds.
//! - Lowering rules ([`Rules`], [`TABLE`]): what the lowering does differently for the
//!   program ([`rules`], entered in `emit` for every form tried). The key is the first 8
//!   bytes of the BLAKE3 hash of the container's `DXIL` part (the console code and its stage
//!   data): the 16 hex digits whose first 8 the `translate` tool prints as `~code` beside a
//!   container's `#hash`.
//!
//! - Rules by the program's own hash ([`Rule`], [`WHOLE`], [`IDLE_LDS_READS`], and the
//!   lowering lists [`ALIKE`], [`HALF_WAVE_LDS`], [`OWN_PART_LDS`], [`BATCHED_LANE_READS`], [`COUNTED_VIEWS`],
//!   [`CHOSEN_SAMPLERS`], [`OWN_BARRIERS`], [`ORDERED_VIEWS`], [`EXCHANGED_ADDS`],
//!   [`STRIPPED_GONE`]): a
//!   form chosen for the program in `emit`, or a lowering detail ([`rule`], [`idle_lds_reads`],
//!   [`lowering`], [`stripped_gone`]: the lists' analyses are general, the lists say for which
//!   programs they are on). The key is the hash a program is known by ([`hash`]): the first 16 hex digits of the BLAKE3 of
//!   its container, which the saved shaders, the logs and the crash reports name it with.
//!
//! Containers that differ only around the code share either of the first two keys, so such a
//! rule holds for each of them; a rule of the third kind is for the one container.

use crate::dxbc::{Container, FourCC};
use crate::ir::Reg;

/// A stretch of one program's code replaced by other code.
pub(crate) struct Code {
    /// The key: the length in bytes and the FNV-1a (64-bit) of the program's GFX10 code as
    /// stored, which is what is replaced. (Containers that differ only around the code share a
    /// rule.)
    pub len: usize,
    pub fnv: u64,
    /// The bytes replaced, `from..to`: `words`, then `s_nop` up to `to`.
    pub from: usize,
    pub to: usize,
    pub words: &'static [u32],
    /// Whether the rule holds on every host, or only on one of 32-lane waves (code that has
    /// no form there; a host with the console's waves runs the title's code as it is).
    pub every_host: bool,
}

/// The table.
pub(crate) const CODE: &[Code] = include!("by_hash/code.rs");

/// The replacement of CS_DefragHeap_ComputeRelocations' scan (0xcc..0x5dc), for the two builds
/// of the program in [`CODE`]: see the comment of the first.
const DEFRAG_SCAN: &[u32] = include!("by_hash/defrag_scan.rs");

/// Power cables: a cable keeps all of its pixels.
///
/// The title draws a thin cable up to half again as wide as it is, and says how much of that is cable. The pixels of the main picture then go by a noise
/// that is another in every frame, as many as are too many, and the title's own filter over the frames makes a thin line of what is left. An upscaler
/// gets loose pixels in place of a line, and makes a frayed rope of them. Here no pixel goes. The width stays the title's: without what it adds a near
/// cable came out thinner than the title's picture has it, with a broken dark line along its lit side. There are two kinds, one of straight pieces and
/// one the card rounds, each with its pixel program. The passes for shadows, mirrors and see-through cables are the title's: no noise takes pixels there.
///
/// `CLANCY_NATIVE_SHADER_CABLES=0` leaves the title's code. (With the title's own filter in place of an upscaler too: a pack is made for both.)
// (origin: NOTICE.md)
const CABLES: &[Code] = &[
    // The pixel goes when the noise is above its share of cable: `v_cmpx_gt_f32 v4, v7`. Above itself it never is.
    cable(2240, 0x9843_5f7c_a605_b139, 0x9C, &[0x7C28_0904]),
    cable(2240, 0x3391_05b6_bb65_7ffe, 0x9C, &[0x7C28_0904]),
];

const fn cable(len: usize, fnv: u64, from: usize, words: &'static [u32]) -> Code {
    Code { len, fnv, from, to: from + 4 * words.len(), words, every_host: true }
}

/// The mesh program of a cable's straight pieces, half a pixel wider on either side, on RX 7000 cards (`super::set_wider_cables`).
///
/// The title has the card draw these pieces wherever they touch a pixel (conservative rasterization). The renderer leaves that out on an RX 7000,
/// whose driver hangs with it, and a cable a pixel wide came out thinner and with gaps. The program reckons half a cable's width in pixels, `r`, and
/// adds `0.5 * min(r, 1)`. Here it adds `0.5 * min(r + 1, 2)`, which is half a pixel more: for the picture, and for where the cable was in the one before.
const WIDER_CABLES: &[Code] = &[
    // `v_max_f32 v22, v31, v31 clamp`
    cable(2880, 0x1ad5_558d_f03f_1eee, 0x52C, &[0x062C_3EF2, 0x1E2C_2CF4]), // v_add_f32 v22, 1.0, v31; v_min_f32 v22, 2.0, v22
    // `v_max_f32 v31, v18, v18 clamp`
    cable(2880, 0x1ad5_558d_f03f_1eee, 0x6F8, &[0x063E_24F2, 0x1E3E_3EF4]), // v_add_f32 v31, 1.0, v18; v_min_f32 v31, 2.0, v31
];

/// The programs of [`CABLES`] by their containers.
const CABLE_PROGRAMS: [u64; 2] = [0xd42a_2d8a_9d2c_954a, 0xff25_dd14_b2e3_c94b];

/// Whether program `h` draws the pixels of the main picture's cables ([`CABLES`]).
pub fn draws_cables(h: u64) -> bool {
    CABLE_PROGRAMS.contains(&h)
}

const S_NOP: u32 = 0xBF80_0000;

/// The rules of [`CODE`] (and [`CABLES`], [`WIDER_CABLES`]) for a program's GFX10 code as stored, on this host, in the table's
/// order: a program may have several, each a stretch of its own.
fn code_rules(code: &[u8]) -> impl Iterator<Item = &'static Code> {
    let (len, fnv) = (code.len(), code_key(code));
    let cables = if super::cables() { CABLES } else { &[] };
    let wider = if super::wider_cables() { WIDER_CABLES } else { &[] };
    CODE.iter()
        .chain(cables)
        .chain(wider)
        .filter(|r| r.every_host || super::host_uses_wave32())
        .filter(move |r| r.len == len && r.fnv == fnv)
}

/// `code` (a program's GFX10 code as stored) with what [`CODE`] replaces in that program on
/// this host.
pub(crate) fn replace_code(code: &mut [u8]) {
    let rules: Vec<&Code> = code_rules(code).collect();
    for rule in rules {
        let words = rule.words.iter().copied().chain(std::iter::repeat(S_NOP));
        for (at, word) in (rule.from..rule.to).step_by(4).zip(words) {
            code[at..at + 4].copy_from_slice(&word.to_le_bytes());
        }
    }
}

/// The FNV-1a (64-bit) of a program's code as stored: with the code's length, the key of a
/// [`Code`] rule.
pub fn code_key(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Shared memory required by replacement code on every host, keyed by the same
/// (length, FNV-1a) as CODE. The last field is the allocation in bytes.
const LDS_BYTES: &[(usize, u64, u32)] = include!("by_hash/lds_bytes.rs");

fn lds_rule(len: usize, fnv: u64) -> Option<u32> {
    LDS_BYTES.iter().find(|e| e.0 == len && e.1 == fnv).map(|e| e.2)
}

/// Only hash candidates. This runs once per lowering attempt, on the original code.
pub(super) fn lds_bytes(code: &[u8], cs: &crate::native::ComputeIo) -> u32 {
    if !LDS_BYTES.iter().any(|e| e.0 == code.len()) {
        return cs.lds_bytes();
    }
    lds_rule(code.len(), code_key(code)).unwrap_or_else(|| cs.lds_bytes())
}

/// What is overridden for one program. The default overrides nothing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Rules {
    /// `ds_swizzle_b32` gives 0 for a source lane outside EXEC, as the ISA has it (the
    /// instruction reads `thread_valid[j] ? data[j] : 0`), where every lane of the wave walks
    /// the code and EXEC is each lane's guard. Without the rule a swizzle reads whatever the
    /// source lane's register holds.
    pub swizzle_exec: bool,
    /// Registers whose values coming into a join over one of its edges the console never
    /// reads ([`Unread`]): the lowering takes those edges for dead (`Lower::live_edges`), so a
    /// value without a host form there stops nothing. The entry's comment says why no lane
    /// that comes that way reads them.
    pub unread: &'static [Unread],
}

/// Registers no lane carries to a read over one edge into a join: the join's and the
/// predecessor's block, each by the offset of its first instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Unread {
    pub join: usize,
    pub from: usize,
    pub regs: &'static [Reg],
}

/// (code hash, the saved container and the program's name, what is overridden).
const TABLE: &[(u64, &str, Rules)] = include!("by_hash/rules.rs");

/// The key of the program in `c`: see the module notes. None without a `DXIL` part.
fn key(c: &Container) -> Option<u64> {
    let code = c.part(FourCC::DXIL)?.data;
    let hash = blake3::hash(code);
    let mut first = [0u8; 8];
    first.copy_from_slice(&hash.as_bytes()[..8]);
    Some(u64::from_be_bytes(first))
}

/// The rules of the program in `c`.
pub(super) fn rules(c: &Container) -> Rules {
    let Some(key) = key(c) else {
        return Rules::default();
    };
    let Some(row) = TABLE.iter().find(|row| row.0 == key) else {
        return Rules::default();
    };
    row.2
}

thread_local! {
    /// The rules of the program being emitted on this thread ([`enter`]).
    static CURRENT: std::cell::Cell<Rules> =
        const { std::cell::Cell::new(Rules { swizzle_exec: false, unread: &[] }) };
}

/// Restores the rules that held before [`enter`] when dropped.
pub(super) struct Entered(Rules);

impl Drop for Entered {
    fn drop(&mut self) {
        CURRENT.set(self.0);
    }
}

/// Makes `rules` the current ones on this thread until the result is dropped: the lowering
/// reads them ([`current`]) for every form of the program it tries.
pub(super) fn enter(rules: Rules) -> Entered {
    Entered(CURRENT.replace(rules))
}

/// The rules of the program being emitted on this thread; none outside [`enter`].
pub(super) fn current() -> Rules {
    CURRENT.get()
}

thread_local! {
    /// The hash of the program being emitted on this thread ([`enter_hash`]).
    static HASH: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Restores the hash that held before [`enter_hash`] when dropped.
pub(super) struct EnteredHash(u64);

impl Drop for EnteredHash {
    fn drop(&mut self) {
        HASH.set(self.0);
    }
}

/// Makes `hash` ([`hash`]) the current program's on this thread until the result is dropped.
pub(super) fn enter_hash(hash: u64) -> EnteredHash {
    EnteredHash(HASH.replace(hash))
}

/// The hash of the program being emitted on this thread; 0 outside [`enter_hash`].
pub(super) fn current_hash() -> u64 {
    HASH.get()
}

/// What is done differently for a program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Rule {
    /// A console wave64 compute program whose thread group is one console wave, on a host of
    /// 32-lane waves: the program as it is, with the per-lane branches around its cross-lane
    /// code taken by the whole console wave (`widen` in the parent module) and the two host
    /// waves exchanging through group memory – before the forms that leave skips out and
    /// before any approximate form. For a program whose wave is its unit of work (a tile, a probe):
    /// each half-wave on its own would compute half-tile results.
    WaveWide,
    /// A console wave64 compute program on a host of 32-lane waves: before any other form
    /// for such a host, the program as the console runs it with every thread carrying two
    /// console lanes (`lane_pairs` in the parent module). A host wave then is a whole console
    /// wave and gives the wave-wide values itself: no group barrier, no group memory but the
    /// dword the host waves count themselves with. The entry's comment names the wave-wide
    /// values and why each half-wave's own would be wrong.
    LanePairs,
    /// A console wave64 compute program whose thread group is one console wave, on a host of
    /// 32-lane waves: before any approximate form, the program as the console runs it. The
    /// per-lane branches around its wave-wide values are taken by the whole console wave
    /// (`widen` in the parent module, on the program with every skip left in), and the two
    /// host waves exchange those values through group memory. The entry's comment names the
    /// wave-wide values and why each half-wave's own would be wrong.
    ///
    /// Unlike [`Rule::WaveWide`] it is tried after the exact forms, with the resources
    /// (waterfall proofs) tracked on the per-lane form of the program and with the lowering's
    /// rules for console branches (`lower::with_console_branches`: lane loops kept whole in
    /// their regions, values made of scalars read without an exchange).
    ConsoleBranches,
    /// A console wave64 compute program whose thread group is one console wave, on a host of
    /// 32-lane waves: the program as it is, with the per-lane branches around its cross-lane
    /// code taken by the whole console wave (`widen` in the parent module) and the two host
    /// waves exchanging through group memory – before the forms that leave skips out and
    /// before any approximate form – and its first-lane reads of values made of scalars alone
    /// given as what each thread's scalars make (`lower::with_made`, `made`), with no
    /// exchange. For a program whose wave is its unit of work: each half-wave on its own would
    /// compute half-wave results.
    ///
    /// Not `emit`'s own wave-wide form, which starts from the program with its skips left
    /// out: there a wave with no lane in EXEC walks into loops the console never enters with
    /// EXEC empty, and a loop left by a VCC test (`s_cbranch_vccz` back while no lane's compare
    /// holds) never ends, since no lane's compare can hold. It runs to the iteration limit
    /// with every group barrier inside it, which is what stood on the card in four runs
    /// (`ptfx_CS_lightAtlas_Sprite`, 0x3898..0x612c, entered with the skip at 0x377c gone).
    WaveWideMade,
    /// A console wave64 compute program on a host of 32-lane waves whose only wave-wide values
    /// are the allocation idiom's (`lower::wave_local` proves it, or the rule does nothing):
    /// before any other form, each host wave as a wave of its own (`lower::with_local_waves`).
    /// Each host wave counts its own lanes and reserves its own slots with its own atomic add:
    /// no group barrier and no group memory but the dword the host waves count themselves with.
    /// For a program whose first form translates, with the two host waves exchanging lane masks
    /// and the reservation's base through group memory, and loses one host wave's slots on a
    /// host: the entry's comment says what was seen.
    LocalWaves,
}

const WHOLE: &[(u64, Rule)] = include!("by_hash/whole.rs");

/// Further entries of [`WHOLE`] read only on an NVIDIA host.
const WHOLE_NVIDIA: &[(u64, Rule)] = include!("by_hash/whole_nvidia.rs");

/// Programs whose LDS reads stay inside the group's memory in the lanes outside EXEC
/// (`lower::with_idle_lds_reads`). Each of them runs on a host of 32-lane waves in a form that
/// leaves skips or early-outs out, so that every lane walks to the group barriers its LDS
/// accesses need; the lanes the console keeps out of a region then stand at its `ds_read`s
/// with whatever their address registers last held (the places of each program with its
/// entries).
// The same holds for every program that reads LDS under a guard; the rule is by hash only so
// that the other programs' translations stay as they are.
const IDLE_LDS_READS: &[u64] = include!("by_hash/idle_lds_reads.rs");

/// Whether the program in `c` is one of [`IDLE_LDS_READS`].
pub(super) fn idle_lds_reads(c: &Container) -> bool {
    idle_lds_reads_of(hash(c))
}

fn idle_lds_reads_of(h: u64) -> bool {
    IDLE_LDS_READS.contains(&h)
}

/// Programs that are one console wave per group and keep wave-uniform data in VGPRs: the
/// lowering asks [`super::alike`] what every lane of the console wave holds alike and which
/// blocks the wave reaches together, instead of the plainer `lower::lane_uniform` and
/// `lower::all_lane_blocks`. A first-lane read of a value alike in every lane is then the
/// lane's own value (no exchange), and a branch on such values is one the wave takes
/// together (the two host waves can meet behind it).
const ALIKE: &[u64] = include!("by_hash/alike.rs");

/// Programs whose LDS is read and written in one lane-branch region that only lanes of one
/// half of the console wave enter (`lower::lds_meetings` with the lane's number): one host wave
/// holds all of them, and the halves meet before and after the region.
const HALF_WAVE_LDS: &[u64] = include!("by_hash/half_wave_lds.rs");

/// Programs whose every LDS write (stores and atomics) goes to a part of LDS that is the
/// thread's own: no other thread writes there. Of a console wave run as two host waves, neither
/// half's writes then need an order with the other half's, only with its reads: the meetings
/// before a write that no read came before are left out (`lower::lds_left_out`), and the next
/// one before a read stays. What bounds each program's addresses: with the entries.
const OWN_PART_LDS: &[u64] = include!("by_hash/own_part_lds.rs");

/// Programs whose lane reads (`v_readlane_b32` at a lane of the other host wave, in a block
/// every lane runs) that stand together in one block share their two group barriers, one LDS
/// dword each (`Lower::lane_reads`).
const BATCHED_LANE_READS: &[u64] = include!("by_hash/batched_lane_reads.rs");

/// Programs that load a 4-dword buffer view from their table only to read its record count
/// (dword 2) as a number, and use the view for nothing else (`Lower::descriptor_data`): the
/// count is the host view's size over the stride of the program's used-resource entry, as for
/// a view an instruction uses.
const COUNTED_VIEWS: &[u64] = include!("by_hash/counted_views.rs");

/// Programs whose immediate sampler is one of two constants by the branch the wave took
/// (`Lower::chosen_samplers`): each constant gets a static sampler of its own, the sample is made
/// with each at the same place and coordinates, and each channel is taken from the sample of the
/// edge the wave came into the join by. The host has no sampler handle that control flow picks
/// (neither a phi nor a select of handles), so the program does not translate otherwise. What
/// the console code does, and the places of each program: with the entries.
const CHOSEN_SAMPLERS: &[u64] = include!("by_hash/chosen_samplers.rs");

/// Programs of several console waves per group, on a host of 32-lane waves, whose LDS needs no
/// barrier beyond the console's own when each host wave runs as a wave of its own (local waves,
/// `lower::with_local_waves`): between two of the console's `s_barrier`s, every LDS dword that
/// one lane writes and another lane reads is touched only by atomics, or by one lane alone. The
/// two host waves of a console wave then keep every order the program relies on without the
/// group barriers a console wave split in two otherwise gets before its LDS accesses
/// (`lower::lds_meetings`), and the wave-wide values are the allocation idiom's, whose
/// reservation may be an atomic add on a counter in LDS (`lower::wave_local`), shared by the
/// whole group as a buffer counter is by every group. These programs' local waves reserve no
/// exchange dwords. (The host waves' own count, `wave_base`, keeps its barrier in the prologue.)
///
/// The number is the LDS the program's own arrays take, in dwords (the console allocates in
/// 512-byte steps): the dword the host waves count themselves with (`wave_base`) goes after it,
/// inside the 32 KiB a host group may have. Every form of the program gets its LDS cut to that
/// number, so the program must not reach past it: say in the entry what bounds its addresses.
const OWN_BARRIERS: &[(u64, u32)] = include!("by_hash/own_barriers.rs");

/// Programs whose console wave runs as two host waves that must meet at a place where the console's
/// code has no wait: what one half reads and the other replaces. With the entries: the offsets of the
/// instructions the group waits ahead of. Only where the host's waves are of 32 lanes.
const HALVES_MEET: &[(u64, &[usize])] = include!("by_hash/halves_meet.rs");

/// A read of radiance that keeps its texel only where the ray ID read at the same place says a
/// ray wrote it ([`RAY_CHECKED_TAPS`], `lower::Lower::ray_written`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct RayChecked {
    /// The radiance view: (root table slot, dword in the table), as `Lower::table_place` gives it.
    pub radiance: (u8, u32),
    /// The ray ID view, an unsigned 2D texture in the same table: (slot, dword) likewise.
    pub ray_id: (u8, u32),
    /// The ID's bit that marks a texel no ray wrote: such a texel reads as black.
    pub no_ray: u32,
    /// The machine offsets (bytes into the program) of the radiance `image_load`s checked.
    pub taps: &'static [usize],
}

/// The water's temporal resolve (`9a33a94e28209a2f`): its centre and
/// its depth-guided neighbours mask bit 29 of the ray ID before they take a radiance texel (a
/// texel with it set, the "no ray" mark among them, is skipped), but the ten taps of its two
/// five-tap fallback searches (from `0x12244` and `0x1246c`) take radiance unchecked. Where no
/// ray was traced the radiance texel is left unwritten (memory another pass aliases), and those
/// taps take what was there: light fringes along the water's edges at night. Here the ten taps
/// read the ray ID at the same coordinates and level and give black where bit 29 is set, as the
/// checked taps never take it.
const RAY_CHECKED_TAPS: &[(u64, RayChecked)] = &[(
    0x9a33_a94e_2820_9a2f,
    RayChecked {
        radiance: (1, 13 * 8),
        ray_id: (1, 6 * 8),
        no_ray: 1 << 29,
        taps: &[
            0x12244, 0x12294, 0x122d0, 0x12314, 0x1236c, // the first search
            0x1246c, 0x124bc, 0x124f8, 0x1253c, 0x12594, // the second
        ],
    },
)];

/// Programs that write a value to group memory under a branch and read it where the lanes have come
/// together again, with nothing between the two: on the console the wave does one after the other, but
/// a driver may read first. A fence of the group's memory goes ahead of each access; no thread waits.
const GROUP_FENCES: &[u64] = include!("by_hash/group_fences.rs");

/// Pixel programs whose unordered views are all rasterizer ordered on the console (its
/// primitive-ordered section, which waits for the earlier overlapping waves before it reads
/// and writes them): every UAV handle of the program is declared rasterizer ordered
/// (`Shader::heap_handle`). What in the console code shows which views the section orders:
/// with the entries.
const ORDERED_VIEWS: &[u64] = include!("by_hash/ordered_views.rs");

/// Pixel programs that ask for a weight on a card with barycentrics and can do without, for a card that has none ([`super::without_barycentrics`]): where
/// one reads a parameter its weights are the card's own, though its registers hold other numbers at times, and what is left of a weight in a register
/// is never looked at. How it was shown: with the entries. One that asks and is not listed is not made for such a card, which would refuse it. (For
/// such a card alone, and so in no program's key.)
pub(super) const NO_WEIGHTS: &[u64] = include!("by_hash/no_weights.rs");

/// Compute programs whose LDS atomic adds (`ds_add_u32`, `ds_add_rtn_u32`) are emitted as a
/// compare-exchange loop on the dword (`lower::Lower::lds_exchanged_add`) instead of an
/// `atomicrmw add`: the same value stored, the same old value returned, for a host driver that
/// refuses the pipeline of the program with the atomic add. What the program adds and what
/// the driver refuses: with the entries.
const EXCHANGED_ADDS: &[u64] = include!("by_hash/exchanged_adds.rs");

/// Programs whose scalar buffer reads (`s_buffer_load_dword*`) of a table's SRV at an offset
/// the code computes must stop at the title's view (`Lower::smem`): each such entry is taken
/// as a slot alone (`HostShader::slot_views`), so the host binds a raw view with the title's
/// bounds and D3D12 gives zero past it, as the console's range check does. Elsewhere the
/// entry may be served from the whole-heap view (`BYTES_IN_HEAP`), which keeps the view's
/// start but not its end. What the program reads past its view: with the entries.
const BOUNDED_SCALAR_READS: &[u64] = include!("by_hash/bounded_scalar_reads.rs");

/// Programs whose samples of the console's 2D array dimension read a cube array: the code works
/// out a face (`v_cubeid`) and adds 8 times the slice, and the title binds a cube array view
/// (`lower`, `array_kind`). By program and byte offset of the sample. What each reads: with
/// the entries.
const CUBE_ARRAYS: &[(u64, usize)] = include!("by_hash/cube_arrays.rs");

/// Programs whose immediate point samplers round to the nearest texel as the console's do
/// (`lower`, `point_rounds`). Why: with the entries.
const ROUNDED_POINT_SAMPLES: &[u64] = include!("by_hash/rounded_point_samples.rs");

/// The shadow programs that read and write the packed tile list and flags (an `R32_UINT` buffer)
/// through the typed view of table 0 dword 480 (user data 4): the tile classifiers, the raster
/// classifiers and the tiled distant-shadow traces. Their typed accesses there are unsigned
/// integers ([`Lowering::uint_buffer`]), not floats, which drew the shadows in a checkerboard.
const UINT_TILE_LISTS: &[u64] = &[
    0x1580e5a72e54fcdf, // CS_ShadowTileSimpleClear
    0x67353810417f6c19, // CS_CalcRTClassificationListCounts
    0x4e9b58cc637d9272, // CS_WriteRTClassificationResults
    0x9991e29feaa26e3e, // CS_ShadowTileClassify
    0x7b2c3c1db2298f44, // CS_ShadowTileBalanceRTCost
    0x0c028454b58543f0, // CS_ShadowUnifiedClearRaster
    0xeae3498e6553afa8, // CS_CalcRasterClassificationListCounts
    0xb8f3f7979d6bbc50, // CS_WriteRasterClassificationResults
    0xa1b20bc47e3c9597, // CS_RTDistantShadowTrace32_Tiled
    0x17829ac71aab4e8d, // CS_RTDistantShadowTraceTemporalUpsample4X32_Tiled
    0xe8c962358d862e3f, // CS_RTDistantShadowTraceLeakPlug32_Tiled
    0xafeea48bbb9913ad, // CS_RTDistantShadowTraceLeakPlugTemporalUpsample4X32_Tiled
];

/// The tiled cascade and misc shadow programs: the tile list of [`UINT_TILE_LISTS`], and an
/// `R32_UINT` cascade view read through the typed view of table 0 dword 40 ([`Lowering::uint_srv`]).
const UINT_CASCADES: &[u64] = &[
    0x191ecaed66eea3b1, // CS_ShadowRenderTiledCascades
    0xab5455fc6abb804f, // CS_ShadowRenderTiledCascadesAlpha
    0xce79e9eba7ae0348, // CS_ShadowRenderTiledCascadesPPPC
    0xbe6ce5d849d51127, // CS_ShadowRenderTiledCascadesCB
    0xd7db57731ada919b, // CS_ShadowRenderTiledCascadesAlphaPPPC
    0x922e1d0ee1e19a85, // CS_ShadowRenderTiledCascadesAlphaCB
    0x20b78ee12ecdb57d, // CS_ShadowRenderTiledCascadesCBPPPC
    0xf133e35efed2a48a, // CS_ShadowRenderTiledCascadesAlphaCBPPPC
    0x804b342cb4b9d1e9, // CS_ShadowRenderTiledMiscCB
    0x65de113e23fa4fdd, // CS_ShadowRenderTiledMisc
    0x31d703207b51549a, // CS_ShadowRenderTiledMiscAlpha
    0x240cb516c1af0bc3, // CS_ShadowRenderTiledMiscHair
    0x1d44a723bdebbf27, // CS_ShadowRenderTiledMiscHairAlpha
    0x56f3bf2d9388e5a7, // CS_ShadowRenderTiledMiscCBPPPC
    0x466ec41d3f9d24c0, // CS_ShadowRenderTiledMiscPPPC
    0xb4b0427232707598, // CS_ShadowRenderTiledMiscHairPPPC
    0xabd7a22106898c66, // CS_ShadowRenderTiledMiscHairAlphaPPPC
    0xfa0bd10a35bfef3c, // CS_ShadowRenderTiledMiscAlphaPPPC
];

/// The lowering details switched on for one program. The default switches nothing on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Lowering {
    /// [`ALIKE`].
    pub alike: bool,
    /// [`HALF_WAVE_LDS`].
    pub halves: bool,
    /// [`OWN_PART_LDS`].
    pub own_part: bool,
    /// [`BATCHED_LANE_READS`].
    pub batch: bool,
    /// [`COUNTED_VIEWS`].
    pub counted: bool,
    /// [`CHOSEN_SAMPLERS`].
    pub chosen_samplers: bool,
    /// [`OWN_BARRIERS`]: the dwords of LDS the program's own arrays take.
    pub own_barriers: Option<u32>,
    /// [`HALVES_MEET`].
    pub halves_meet: &'static [usize],
    /// [`GROUP_FENCES`].
    pub group_fence: bool,
    /// [`RAY_CHECKED_TAPS`].
    pub ray_checked: Option<RayChecked>,
    /// [`ORDERED_VIEWS`].
    pub ordered_views: bool,
    /// [`EXCHANGED_ADDS`].
    pub exchanged_adds: bool,
    /// [`BOUNDED_SCALAR_READS`].
    pub bounded_scalar_reads: bool,
    /// [`CUBE_ARRAYS`]: the byte offset of the sample.
    pub cube_array_sample: Option<usize>,
    /// [`ROUNDED_POINT_SAMPLES`].
    pub rounded_points: bool,
    /// Table view containing a scalar unsigned UAV: user-data index and table dword.
    pub uint_buffer: Option<(u8, u32)>,
    /// Table view of a scalar unsigned SRV read through a typed load: user-data index and table
    /// dword.
    pub uint_srv: Option<(u8, u32)>,
    /// [`UNCOUNTED`].
    pub uncounted: Option<Uncounted>,
}

/// A loop that leaves out what is past a fixed count, made to take it all.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Uncounted {
    /// The compare `count > n`, by offset: always true, what it was being remembered.
    pub count: usize,
    /// Compares behind it, by offset, and what they are where `count` was false.
    pub past: &'static [(usize, bool)],
}

/// 2620618869072a85, which sorts the lights of a tile of 16 x 16 pixels: which are traced, and with how many rays. It has room for the weights
/// of 16 lights with a shadow and leaves out the others (0x255c). Nothing then writes their entries of the shadow mask's table, which stay at
/// the clear's 0xffff_ffff; the lighting takes that for a block of the atlas outside the texture and reads 0: dark boxes where a night road has
/// many headlights. The lights past the sixteenth are traced as the dimmest are, one ray in eight pixels: under 0.75 (0x2714), 0.25 (0x2720)
/// and 0.5 (0x2734) of the tile's light, over the two thresholds for none (0x2754, 0x275c), without the mark of a light that matters (0x2764).
const UNCOUNTED: &[(u64, Uncounted)] = &[(
    0x2620_6188_6907_2a85,
    Uncounted {
        count: 0x255c,
        past: &[(0x2714, true), (0x2720, true), (0x2734, true), (0x2754, false), (0x275c, false), (0x2764, false)],
    },
)];

/// The lowering details of the program in `c`.
pub(super) fn lowering(c: &Container) -> Lowering {
    lowering_of(hash(c))
}

fn lowering_of(h: u64) -> Lowering {
    Lowering {
        alike: ALIKE.contains(&h),
        halves: HALF_WAVE_LDS.contains(&h),
        own_part: OWN_PART_LDS.contains(&h),
        batch: BATCHED_LANE_READS.contains(&h),
        counted: COUNTED_VIEWS.contains(&h),
        chosen_samplers: CHOSEN_SAMPLERS.contains(&h),
        own_barriers: OWN_BARRIERS.iter().find(|e| e.0 == h).map(|e| e.1),
        halves_meet: HALVES_MEET.iter().find(|e| e.0 == h && super::host_uses_wave32()).map_or(&[], |e| e.1),
        group_fence: GROUP_FENCES.contains(&h),
        ray_checked: RAY_CHECKED_TAPS.iter().find(|e| e.0 == h).map(|e| e.1),
        ordered_views: ORDERED_VIEWS.contains(&h),
        exchanged_adds: EXCHANGED_ADDS.contains(&h),
        bounded_scalar_reads: BOUNDED_SCALAR_READS.contains(&h),
        cube_array_sample: CUBE_ARRAYS.iter().find(|e| e.0 == h).map(|e| e.1),
        rounded_points: ROUNDED_POINT_SAMPLES.contains(&h),
        // The shadow programs access packed tile flags (and the cascades' view) through R32_UINT.
        uint_buffer: (UINT_TILE_LISTS.contains(&h) || UINT_CASCADES.contains(&h)).then_some((4, 480)),
        uint_srv: UINT_CASCADES.contains(&h).then_some((4, 40)),
        uncounted: UNCOUNTED.iter().find(|e| e.0 == h).map(|e| e.1),
    }
}

#[test]
fn one_program_takes_the_lights_past_its_count() {
    let u = lowering_of(0x2620_6188_6907_2a85).uncounted.expect("the classifier of the tiles");
    assert!(u.past.iter().all(|&(at, _)| at > u.count), "each compare stands behind the count's");
    assert_eq!(lowering_of(0x922e_1d0e_e1e1_9a85).uncounted, None);
}

thread_local! {
    /// The lowering details of the program being emitted on this thread ([`enter_lowering`]).
    static LOWERING: std::cell::Cell<Lowering> =
        const { std::cell::Cell::new(Lowering {
            alike: false,
            halves: false,
            own_part: false,
            batch: false,
            counted: false,
            chosen_samplers: false,
            own_barriers: None,
            halves_meet: &[],
            group_fence: false,
            ray_checked: None,
            ordered_views: false,
            exchanged_adds: false,
            bounded_scalar_reads: false,
            cube_array_sample: None,
            rounded_points: false,
            uint_buffer: None,
            uint_srv: None,
            uncounted: None,
        }) };
}

/// Restores the details that held before [`enter_lowering`] when dropped.
pub(super) struct EnteredLowering(Lowering);

impl Drop for EnteredLowering {
    fn drop(&mut self) {
        LOWERING.set(self.0);
    }
}

/// Makes `l` the current details on this thread until the result is dropped: the lowering
/// reads them ([`current_lowering`]) for every form of the program it tries.
pub(super) fn enter_lowering(l: Lowering) -> EnteredLowering {
    EnteredLowering(LOWERING.replace(l))
}

/// The lowering details of the program being emitted on this thread; none outside
/// [`enter_lowering`].
pub(super) fn current_lowering() -> Lowering {
    LOWERING.get()
}

/// Programs whose stripped forms (`ir::without_early_outs`, `ir::without_skips`, alone or under
/// the wave-wide branches) keep each `s_cbranch_execz` they leave out as a mark, and keep a wave
/// that has no lane left there from what the console does not run behind it (`ir::gone_on`,
/// `lower::Lower::gone`): at an early-out it ends; behind a skip it loads and stores nothing and
/// leaves every loop at its next test. What in the console code asks for it: with the entries.
///
/// Keyed by hash so that no other program reaches the code: CS_ClusterLightsWorldSpace
/// (d3e5b737ea7cc150), whose APPROXIMATE local-waves form also leaves early-outs out, chose
/// another form with it and stays as it was.
pub(super) const STRIPPED_GONE: &[u64] = include!("by_hash/stripped_gone.rs");

/// Whether the program in `c` is one of [`STRIPPED_GONE`].
pub(super) fn stripped_gone(c: &Container) -> bool {
    stripped_gone_of(hash(c))
}

fn stripped_gone_of(h: u64) -> bool {
    STRIPPED_GONE.contains(&h)
}

/// Programs never paired for their counters ([`super::counts_in_order`]): the six tiled shadow
/// programs with code that moves values between lanes, for which lane pairs draw dark blocks on
/// 32-lane hosts, why is open (the note in `by_hash/stripped_gone.rs`).
const UNPAIRED: [u64; 6] = [
    0xf133e35efed2a48a,
    0x20b78ee12ecdb57d,
    0xce79e9eba7ae0348,
    0xfa0bd10a35bfef3c,
    0x922e1d0ee1e19a85,
    0xbe6ce5d849d51127,
];

/// Whether the program in `c` is one of [`UNPAIRED`].
pub(super) fn unpaired(c: &Container) -> bool {
    UNPAIRED.contains(&hash(c))
}

/// Whether program `h` reads its tables' constants only through the tables' lists, never through
/// root constant buffers ([`super::HostShader::rooted`]): the sun's two 16x16 tile programs, whose
/// tiles went dark with their constants bound so on NVIDIA.
pub(super) fn reads_lists(h: u64) -> bool {
    matches!(h, 0x2f03a2df10503cef | 0x9991e29feaa26e3e)
}

/// The hash `c` is known by, as a number (its 16 hex digits).
pub(super) fn hash(c: &Container) -> u64 {
    let h = blake3::hash(c.raw);
    u64::from_be_bytes(h.as_bytes()[..8].try_into().expect("8 bytes"))
}

/// The rule for the program in `c`, if it has one.
pub(super) fn rule(c: &Container) -> Option<Rule> {
    rule_of(hash(c))
}

fn rule_of(h: u64) -> Option<Rule> {
    let nvidia = || WHOLE_NVIDIA.iter().find(|e| e.0 == h).filter(|_| super::host_nvidia());
    WHOLE.iter().find(|e| e.0 == h).or_else(nvidia).map(|e| e.1)
}

/// [`rules_for`] of a program no table names.
pub const NO_RULES: [u8; 32] = [0; 32];

/// What marks a program as one a subsystem has a part in: the subsystem's name. (Its source, until
/// 2026-12-23: an edit made every such program's translation again, changed or not.)
fn scoped_digest(cell: &'static std::sync::OnceLock<[u8; 32]>, name: &'static str) -> &'static [u8; 32] {
    cell.get_or_init(|| *blake3::hash(name.as_bytes()).as_bytes())
}

fn scoped_rayquery_digest() -> &'static [u8; 32] {
    static DIGEST: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();
    scoped_digest(&DIGEST, "rayquery")
}

fn scoped_alike_digest() -> &'static [u8; 32] {
    static DIGEST: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();
    scoped_digest(&DIGEST, "alike")
}

fn scoped_own_bits_digest() -> &'static [u8; 32] {
    static DIGEST: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();
    scoped_digest(&DIGEST, "own bits")
}

fn scoped_sites_plan_digest() -> &'static [u8; 32] {
    static DIGEST: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();
    scoped_digest(&DIGEST, "sites plan")
}

fn scoped_pairs_digest() -> &'static [u8; 32] {
    static DIGEST: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();
    scoped_digest(&DIGEST, "pairs")
}

fn scoped_intersect_digest() -> &'static [u8; 32] {
    static DIGEST: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();
    scoped_digest(&DIGEST, "intersect")
}

fn scoped_perm_digest() -> &'static [u8; 32] {
    static DIGEST: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();
    scoped_digest(&DIGEST, "perm")
}

fn scoped_counted_digest() -> &'static [u8; 32] {
    static DIGEST: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();
    scoped_digest(&DIGEST, "counted")
}

pub(super) fn tag13_gate(program: &crate::native::NativeProgram, host_wave32: bool) -> bool {
    host_wave32
        && program.wave64
        && matches!(
            program.io,
            crate::native::StageIo::Cs(cs) if cs.threads.iter().product::<u32>() > 32
        )
}

/// The rules by hash and optional subsystem sources that apply to `container`,
/// as one digest (tags 1–7 for rules/tables, and tags 11–17 for scoped
/// subsystems: `rayquery.rs` + `sites/plan.rs` for `sites`, `alike.rs` for
/// `ALIKE`, `own_bits.rs` for wave64 CS > 32 threads on wave32 hosts,
/// `bitcode/pairs.rs` for `Rule::LanePairs` on wave64 CS targeting wave32 and for a group of
/// one console wave with several counters in group memory,
/// `intersect.rs` for BVH ops, `lower/perm.rs` for `v_perm_b32`/`v_movrel*`,
/// and `counted.rs` for backward branches); [`NO_RULES`] when none applies.
pub fn rules_for(container: &[u8]) -> [u8; 32] {
    let Ok(c) = Container::parse(container) else {
        return NO_RULES;
    };
    let h = hash(&c);
    let program = super::translated_program(&c).ok();
    let r = rules(&c);
    rules_digest(
        h,
        program.as_ref(),
        r,
        super::host_uses_wave32(),
        #[cfg(test)]
        None,
    )
}

fn rules_digest(
    h: u64,
    program: Option<&crate::native::NativeProgram>,
    r: Rules,
    host_wave32: bool,
    #[cfg(test)] tags: Option<&mut Vec<u64>>,
) -> [u8; 32] {
    rules_digest_with_scoped(
        h,
        program,
        r,
        host_wave32,
        scoped_rayquery_digest(),
        scoped_sites_plan_digest(),
        scoped_alike_digest(),
        scoped_own_bits_digest(),
        scoped_pairs_digest(),
        scoped_intersect_digest(),
        scoped_perm_digest(),
        scoped_counted_digest(),
        #[cfg(test)]
        tags,
    )
}

#[allow(clippy::too_many_arguments)]
fn rules_digest_with_scoped(
    h: u64,
    program: Option<&crate::native::NativeProgram>,
    r: Rules,
    host_wave32: bool,
    scoped_rayquery: &[u8; 32],
    scoped_sites_plan: &[u8; 32],
    scoped_alike: &[u8; 32],
    scoped_own_bits: &[u8; 32],
    scoped_pairs: &[u8; 32],
    scoped_intersect: &[u8; 32],
    scoped_perm: &[u8; 32],
    scoped_counted: &[u8; 32],
    #[cfg(test)] mut tags: Option<&mut Vec<u64>>,
) -> [u8; 32] {
    let mut f = Feed(blake3::Hasher::new());
    let mut any = false;
    macro_rules! push_tag {
        ($tag:expr) => {{
            f.u64($tag);
            #[cfg(test)]
            if let Some(log) = tags.as_deref_mut() {
                log.push($tag);
            }
        }};
    }
    // [`CODE`], by the code of the program `translate` builds from
    // (`NativeProgram::patched_code`), on this host
    for rule in program.into_iter().flat_map(|p| code_rules(&p.code)) {
        let Code { len, fnv, from, to, words, every_host } = rule;
        push_tag!(1);
        f.usize(*len);
        f.u64(*fnv);
        f.usize(*from);
        f.usize(*to);
        f.list(words, |f, &w| f.u32(w));
        f.bool(*every_host);
        any = true;
    }
    // [`LDS_BYTES`], by the same code
    if let Some(bytes) = program.and_then(|p| lds_rule(p.code.len(), code_key(&p.code))) {
        push_tag!(10);
        f.u32(bytes);
        any = true;
    }
    // [`TABLE`], by the code's key
    if r != Rules::default() {
        let Rules { swizzle_exec, unread } = r;
        push_tag!(2);
        f.bool(swizzle_exec);
        f.list(unread, |f, u| {
            let Unread { join, from, regs } = u;
            f.usize(*join);
            f.usize(*from);
            f.list(regs, |f, &r| f.reg(r));
        });
        any = true;
    }
    // [`WHOLE`]
    if let Some(rule) = rule_of(h) {
        push_tag!(3);
        f.u64(match rule {
            Rule::WaveWide => 0,
            Rule::LanePairs => 1,
            Rule::ConsoleBranches => 2,
            Rule::WaveWideMade => 3,
            Rule::LocalWaves => 4,
        });
        any = true;
    }
    // the lowering lists
    let l = lowering_of(h);
    if l != Lowering::default() {
        let Lowering {
            alike, halves, batch, counted, chosen_samplers, own_barriers, halves_meet, group_fence, ray_checked, ordered_views, exchanged_adds,
            bounded_scalar_reads, cube_array_sample, rounded_points, uint_buffer, uint_srv, own_part, uncounted,
        } = l;
        push_tag!(4);
        for on in [alike, halves, batch, counted, chosen_samplers] {
            f.bool(on);
        }
        match own_barriers {
            None => f.u64(0),
            Some(dwords) => {
                f.u64(1);
                f.u32(dwords);
            }
        }
        f.bool(ordered_views);
        f.bool(exchanged_adds);
        if !halves_meet.is_empty() {
            f.u64(27);
            f.list(halves_meet, |f, &at| f.usize(at));
        }
        if group_fence {
            f.u64(28);
        }
        if let Some(RayChecked { radiance, ray_id, no_ray, taps }) = ray_checked {
            f.u64(24);
            for (slot, dword) in [radiance, ray_id] {
                f.u8(slot);
                f.u32(dword);
            }
            f.u32(no_ray);
            f.list(taps, |f, &at| f.usize(at));
        }
        if let Some((user_data, dword)) = uint_buffer {
            f.u64(8);
            f.u64(u64::from(user_data));
            f.u32(dword);
        }
        // Only when on: the digest of every program the list does not name stays as it was.
        if bounded_scalar_reads {
            f.u64(9);
        }
        if let Some(offset) = cube_array_sample {
            f.u64(13);
            f.usize(offset);
        }
        if rounded_points {
            f.u64(14);
        }
        if own_part {
            f.u64(15);
        }
        if let Some((user_data, dword)) = uint_srv {
            f.u64(16);
            f.u64(u64::from(user_data));
            f.u32(dword);
        }
        if let Some(Uncounted { count, past }) = uncounted {
            f.u64(48);
            f.usize(count);
            f.list(past, |f, &(at, is)| {
                f.usize(at);
                f.bool(is);
            });
        }
        any = true;
    }
    if idle_lds_reads_of(h) {
        push_tag!(5);
        any = true;
    }
    if stripped_gone_of(h) {
        push_tag!(6);
        any = true;
    }
    // (tag 7 + tag 11 for scoped `emit/rayquery.rs` and `emit/sites/plan.rs`)
    let has_site = super::sites::feed(h, &mut f);
    if has_site {
        #[cfg(test)]
        if let Some(log) = tags.as_deref_mut() {
            log.push(7);
        }
        push_tag!(11);
        f.bytes(scoped_rayquery);
        f.bytes(scoped_sites_plan);
        any = true;
    }
    if l.alike {
        push_tag!(12);
        f.bytes(scoped_alike);
        any = true;
    }
    if program.is_some_and(|p| tag13_gate(p, host_wave32)) {
        push_tag!(13);
        f.bytes(scoped_own_bits);
        any = true;
    }
    let features = program.map_or(crate::gfx10::CodeFeatures::ALL, |p| {
        crate::gfx10::scan_features(&p.patched_code())
    });
    // (paired by name, or for its counters: `emit`'s `counts_in_order`)
    let named = rule_of(h) == Some(Rule::LanePairs)
        && program.is_none_or(|p| p.stage == crate::native::HwStage::Cs && p.wave64);
    if host_wave32 && (named || features.group_counters && program.is_some_and(super::one_console_wave)) {
        push_tag!(14);
        f.bytes(scoped_pairs);
        any = true;
    }
    if features.bvh {
        push_tag!(15);
        f.bytes(scoped_intersect);
        any = true;
    }
    if features.perm_or_indexed_vgpr {
        push_tag!(16);
        f.bytes(scoped_perm);
        any = true;
    }
    if features.backward_branch || has_site {
        push_tag!(17);
        f.bytes(scoped_counted);
        any = true;
    }
    if any { *f.0.finalize().as_bytes() } else { NO_RULES }
}

/// The encoding [`rules_for`] digests: every number as 8 bytes little-endian, a list with its
/// length first, a choice by a number of its own.
pub(super) struct Feed(blake3::Hasher);

impl Feed {
    pub(super) fn u64(&mut self, v: u64) {
        self.0.update(&v.to_le_bytes());
    }

    pub(super) fn usize(&mut self, v: usize) {
        self.u64(v as u64);
    }

    pub(super) fn u32(&mut self, v: u32) {
        self.u64(u64::from(v));
    }

    pub(super) fn u8(&mut self, v: u8) {
        self.u64(u64::from(v));
    }

    pub(super) fn bool(&mut self, v: bool) {
        self.u64(u64::from(v));
    }

    pub(super) fn reg(&mut self, r: Reg) {
        match r {
            Reg::S(n) => {
                self.u64(0);
                self.u8(n);
            }
            Reg::Scc => self.u64(1),
            Reg::V(n) => {
                self.u64(2);
                self.u8(n);
            }
        }
    }

    pub(super) fn list<T>(&mut self, items: &[T], mut each: impl FnMut(&mut Self, &T)) {
        self.usize(items.len());
        for item in items {
            each(self, item);
        }
    }

    pub(super) fn bytes(&mut self, v: &[u8]) {
        self.usize(v.len());
        self.0.update(v);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each program once per table: of a hash [`TABLE`], [`WHOLE`] or [`OWN_BARRIERS`] names
    /// twice only the first entry would be read, and a list that names one twice holds a copy
    /// meant for another program. ([`CODE`] may hold several stretches of one program's code.)
    /// The tables are grouped by program family, not sorted; lookups and [`rules_for`] do not
    /// depend on the order.
    #[test]
    fn tables_name_each_program_once() {
        let tables: [(&str, Vec<u64>); 17] = [
            ("TABLE", TABLE.iter().map(|e| e.0).collect()),
            ("WHOLE", WHOLE.iter().map(|e| e.0).collect()),
            ("OWN_BARRIERS", OWN_BARRIERS.iter().map(|e| e.0).collect()),
            ("IDLE_LDS_READS", IDLE_LDS_READS.to_vec()),
            ("ALIKE", ALIKE.to_vec()),
            ("HALF_WAVE_LDS", HALF_WAVE_LDS.to_vec()),
            ("OWN_PART_LDS", OWN_PART_LDS.to_vec()),
            ("BATCHED_LANE_READS", BATCHED_LANE_READS.to_vec()),
            ("BOUNDED_SCALAR_READS", BOUNDED_SCALAR_READS.to_vec()),
            ("CUBE_ARRAYS", CUBE_ARRAYS.iter().map(|e| e.0).collect()),
            ("ROUNDED_POINT_SAMPLES", ROUNDED_POINT_SAMPLES.to_vec()),
            ("COUNTED_VIEWS", COUNTED_VIEWS.to_vec()),
            ("CHOSEN_SAMPLERS", CHOSEN_SAMPLERS.to_vec()),
            ("ORDERED_VIEWS", ORDERED_VIEWS.to_vec()),
            ("NO_WEIGHTS", NO_WEIGHTS.to_vec()),
            ("EXCHANGED_ADDS", EXCHANGED_ADDS.to_vec()),
            ("STRIPPED_GONE", STRIPPED_GONE.to_vec()),
        ];
        for (name, table) in tables {
            let mut seen = std::collections::HashSet::new();
            let twice: Vec<String> = table
                .iter()
                .filter(|&&h| !seen.insert(h))
                .map(|h| format!("{h:016x}"))
                .collect();
            assert!(twice.is_empty(), "{name} names {twice:?} more than once");
        }
    }

    #[test]
    fn scoped_and_core_sources_are_disjoint_and_unparsed_rules_stay_empty() {
        let core = crate::sources();
        let scoped = crate::scoped_sources();
        let aux = crate::aux_sources();
        assert!(!core.is_empty());
        assert_eq!(scoped.len(), 9);
        assert_eq!(aux.len(), 12);
        for s in scoped {
            assert!(!core.contains(s), "scoped source leaked into core sources");
            assert!(!aux.contains(s), "scoped source overlapped aux sources");
        }
        for s in aux {
            assert!(!core.contains(s), "aux source leaked into core sources");
        }
        assert_eq!(rules_for(b"not-a-dxbc"), NO_RULES);
    }

    fn cs_program(wave64: bool, threads: [u32; 3]) -> crate::native::NativeProgram {
        crate::native::NativeProgram {
            stage: crate::native::HwStage::Cs,
            wave64,
            vgprs: 0,
            layout: Vec::new(),
            used: Vec::new(),
            io: crate::native::StageIo::Cs(crate::native::ComputeIo { rsrc2: 0, threads }),
            code: 0xBF81_0000u32.to_le_bytes().to_vec(),
        }
    }

    #[test]
    fn tag13_gate_respects_wave64_cs_threads_and_host() {
        const UNLISTED: u64 = 0xDEAD_BEEF_CAFE_0001;
        assert_eq!(rule_of(UNLISTED), None);
        for threads in [[64, 1, 1], [8, 8, 1], [128, 1, 1]] {
            let p = cs_program(true, threads);
            let mut tags = Vec::new();
            let d = rules_digest(UNLISTED, Some(&p), Rules::default(), true, Some(&mut tags));
            assert!(tags.contains(&13), "threads {threads:?} on wave32 host must emit tag 13");
            assert_ne!(d, NO_RULES);

            tags.clear();
            let d_off = rules_digest(UNLISTED, Some(&p), Rules::default(), false, Some(&mut tags));
            assert!(!tags.contains(&13), "wave64 host must not emit tag 13");
            assert_eq!(d_off, NO_RULES);
        }

        let small = cs_program(true, [32, 1, 1]);
        let mut tags = Vec::new();
        let d_small = rules_digest(UNLISTED, Some(&small), Rules::default(), true, Some(&mut tags));
        assert!(!tags.contains(&13));
        assert_eq!(d_small, NO_RULES);

        let w32 = cs_program(false, [64, 1, 1]);
        tags.clear();
        let _ = rules_digest(UNLISTED, Some(&w32), Rules::default(), true, Some(&mut tags));
        assert!(!tags.contains(&13));

        for stage in [crate::native::HwStage::Ps, crate::native::HwStage::Vs] {
            let mut gfx = cs_program(true, [64, 1, 1]);
            gfx.stage = stage;
            gfx.io = crate::native::StageIo::None;
            tags.clear();
            let _ = rules_digest(UNLISTED, Some(&gfx), Rules::default(), true, Some(&mut tags));
            assert!(!tags.contains(&13), "{stage:?} must not emit tag 13");
        }
    }

    #[test]
    fn tag13_includes_local_waves() {
        // A program listed with `Rule::LocalWaves` falls back to `own_bits::find`. The water's
        // `0x1aa247ed3653b616`, the last one listed, moved to `Rule::LanePairs` (issue 664), so
        // the check runs only while one is listed.
        let Some(&(H, _)) = WHOLE.iter().find(|(_, r)| *r == Rule::LocalWaves) else {
            assert_eq!(rule_of(0x1aa2_47ed_3653_b616), Some(Rule::LanePairs));
            return;
        };
        let p = cs_program(true, [128, 1, 1]);
        let mut tags = Vec::new();
        let _ = rules_digest(H, Some(&p), Rules::default(), true, Some(&mut tags));
        assert!(tags.contains(&3));
        assert!(tags.contains(&13), "LocalWaves fallback must keep tag 13");
    }

    #[test]
    fn tag12_iff_alike() {
        let p = cs_program(true, [32, 1, 1]);
        let mut tags = Vec::new();
        let _ = rules_digest(ALIKE[0], Some(&p), Rules::default(), false, Some(&mut tags));
        assert!(tags.contains(&4));
        assert!(tags.contains(&12), "ALIKE entry must emit tag 12: {tags:?}");

        tags.clear();
        let _ = rules_digest(0xDEAD_BEEF_CAFE_0002, Some(&p), Rules::default(), false, Some(&mut tags));
        assert!(!tags.contains(&12));
    }

    #[test]
    fn tag11_iff_sites() {
        let h_site = super::super::sites::first_table_hash();
        let p = cs_program(false, [64, 1, 1]);
        let mut tags = Vec::new();
        let _ = rules_digest(h_site, Some(&p), Rules::default(), false, Some(&mut tags));
        assert!(
            tags.contains(&7) && tags.contains(&11) && tags.contains(&17),
            "sites entry must emit tags 7, 11, and 17: {tags:?}"
        );

        tags.clear();
        let _ = rules_digest(0xDEAD_BEEF_CAFE_0003, Some(&p), Rules::default(), false, Some(&mut tags));
        assert!(!tags.contains(&7) && !tags.contains(&11) && !tags.contains(&17));
    }

    #[test]
    fn tags_14_to_17_gate_by_rule_and_code_features() {
        let to_bytes = |words: &[u32]| -> Vec<u8> { words.iter().flat_map(|w| w.to_le_bytes()).collect() };
        const UNLISTED: u64 = 0xDEAD_BEEF_CAFE_0004;

        // Tag 14: Rule::LanePairs only on wave64 CS targeting wave32 host.
        let h_pairs = WHOLE
            .iter()
            .find(|(_, r)| *r == Rule::LanePairs)
            .expect("LanePairs rule entry")
            .0;
        let cs64 = cs_program(true, [64, 1, 1]);
        let mut tags = Vec::new();
        let _ = rules_digest(h_pairs, Some(&cs64), Rules::default(), true, Some(&mut tags));
        assert!(tags.contains(&14), "LanePairs wave64 CS on wave32 must emit tag 14: {tags:?}");
        tags.clear();
        let _ = rules_digest(h_pairs, Some(&cs64), Rules::default(), false, Some(&mut tags));
        assert!(!tags.contains(&14), "wave64 host must not emit tag 14: {tags:?}");

        // Tag 15: BVH opcode (`image_bvh64_intersect_ray`: MIMG op 0xE7 => bit 7 in bit 0).
        let mut p_bvh = cs_program(false, [64, 1, 1]);
        p_bvh.code = to_bytes(&[0xF000_0000 | (0x67u32 << 18) | 1, 0x0000_0000, 0xBF81_0000]);
        tags.clear();
        let _ = rules_digest(UNLISTED, Some(&p_bvh), Rules::default(), false, Some(&mut tags));
        assert!(tags.contains(&15) && !tags.contains(&16) && !tags.contains(&17), "{tags:?}");

        // Tag 16: v_perm_b32 / v_movrel*.
        let mut p_perm = cs_program(false, [64, 1, 1]);
        p_perm.code = to_bytes(&[0xD400_0000 | (0x344 << 16), 0x0402_0000, 0xBF81_0000]);
        tags.clear();
        let _ = rules_digest(UNLISTED, Some(&p_perm), Rules::default(), false, Some(&mut tags));
        assert!(tags.contains(&16) && !tags.contains(&15) && !tags.contains(&17), "{tags:?}");

        // Tag 17: backward branch.
        let mut p_loop = cs_program(false, [64, 1, 1]);
        p_loop.code = to_bytes(&[0x0600_0200, 0xBF82_FFFE, 0xBF81_0000]);
        tags.clear();
        let _ = rules_digest(UNLISTED, Some(&p_loop), Rules::default(), false, Some(&mut tags));
        assert!(tags.contains(&17) && !tags.contains(&15) && !tags.contains(&16), "{tags:?}");

        // None program fails closed on code feature tags (15..=17).
        tags.clear();
        let _ = rules_digest(UNLISTED, None, Rules::default(), false, Some(&mut tags));
        assert!(tags.contains(&15) && tags.contains(&16) && tags.contains(&17), "{tags:?}");
    }

    #[test]
    fn flipping_each_scoped_digest_changes_only_matching_programs() {
        let to_bytes = |words: &[u32]| -> Vec<u8> { words.iter().flat_map(|w| w.to_le_bytes()).collect() };
        const UNLISTED: u64 = 0xDEAD_BEEF_CAFE_0011;
        let h_site = super::super::sites::first_table_hash();
        let h_alike = ALIKE[0];
        let h_pairs = WHOLE.iter().find(|(_, r)| *r == Rule::LanePairs).unwrap().0;

        let p_plain = cs_program(false, [64, 1, 1]);
        let p_own_off = cs_program(true, [32, 1, 1]);
        let p_own_on = cs_program(true, [64, 1, 1]);
        let p_pairs = {
            let mut p = cs_program(true, [32, 1, 1]);
            p.code = vec![0x00, 0x00, 0x81, 0xBF]; // s_endpgm
            p
        };
        let mut p_bvh = cs_program(false, [64, 1, 1]);
        p_bvh.code = to_bytes(&[0xF000_0000 | (0x67u32 << 18) | 1, 0x0000_0000, 0xBF81_0000]);
        let mut p_perm = cs_program(false, [64, 1, 1]);
        p_perm.code = to_bytes(&[0xD400_0000 | (0x344 << 16), 0x0402_0000, 0xBF81_0000]);
        let mut p_loop = cs_program(false, [64, 1, 1]);
        p_loop.code = to_bytes(&[0x0600_0200, 0xBF82_FFFE, 0xBF81_0000]);

        let base: [[u8; 32]; 8] = std::array::from_fn(|i| [0x10 + i as u8; 32]);
        let eval = |d: &[[u8; 32]; 8]| -> Vec<[u8; 32]> {
            vec![
                rules_digest_with_scoped(h_site, Some(&p_plain), Rules::default(), true, &d[0], &d[1], &d[2], &d[3], &d[4], &d[5], &d[6], &d[7], None),
                rules_digest_with_scoped(h_alike, Some(&p_own_off), Rules::default(), true, &d[0], &d[1], &d[2], &d[3], &d[4], &d[5], &d[6], &d[7], None),
                rules_digest_with_scoped(UNLISTED, Some(&p_own_on), Rules::default(), true, &d[0], &d[1], &d[2], &d[3], &d[4], &d[5], &d[6], &d[7], None),
                rules_digest_with_scoped(h_pairs, Some(&p_pairs), Rules::default(), true, &d[0], &d[1], &d[2], &d[3], &d[4], &d[5], &d[6], &d[7], None),
                rules_digest_with_scoped(UNLISTED, Some(&p_bvh), Rules::default(), true, &d[0], &d[1], &d[2], &d[3], &d[4], &d[5], &d[6], &d[7], None),
                rules_digest_with_scoped(UNLISTED, Some(&p_perm), Rules::default(), true, &d[0], &d[1], &d[2], &d[3], &d[4], &d[5], &d[6], &d[7], None),
                rules_digest_with_scoped(UNLISTED, Some(&p_loop), Rules::default(), true, &d[0], &d[1], &d[2], &d[3], &d[4], &d[5], &d[6], &d[7], None),
                rules_digest_with_scoped(UNLISTED, Some(&p_plain), Rules::default(), true, &d[0], &d[1], &d[2], &d[3], &d[4], &d[5], &d[6], &d[7], None),
            ]
        };

        let ref_out = eval(&base);
        // Expected changed indices when each scoped module digest flips:
        // 0:rayquery -> [0], 1:sites/plan -> [0], 2:alike -> [1], 3:own_bits -> [2],
        // 4:pairs -> [3], 5:intersect -> [4], 6:perm -> [5], 7:counted -> [0, 6]
        let expected: [&[usize]; 8] = [&[0], &[0], &[1], &[2], &[3], &[4], &[5], &[0, 6]];
        for (slot, want_changed) in expected.iter().enumerate() {
            let mut mutated = base;
            mutated[slot][0] ^= 1;
            let got = eval(&mutated);
            for (idx, (g, r)) in got.iter().zip(ref_out.iter()).enumerate() {
                assert_eq!(
                    g != r,
                    want_changed.contains(&idx),
                    "slot {slot} flip mismatched at program index {idx}"
                );
            }
        }
    }

    /// #3683's three-bucket flip test, kept beside #3875's eight-bucket one (merge of
    /// both): the other five scoped digests are held fixed.
    #[test]
    fn flipping_rayquery_alike_own_bits_changes_only_matching_programs() {
        const UNLISTED: u64 = 0xDEAD_BEEF_CAFE_0010;
        let h_site = super::super::sites::first_table_hash();
        let h_alike = ALIKE[0];
        let p_w32 = cs_program(false, [64, 1, 1]);
        let p_own_off = cs_program(true, [32, 1, 1]);
        let p_own_on = cs_program(true, [64, 1, 1]);

        let d_rq0 = [0x11u8; 32];
        let d_al0 = [0x22u8; 32];
        let d_ob0 = [0x33u8; 32];
        let flip = |mut d: [u8; 32]| {
            d[0] ^= 1;
            d
        };
        let compute = |h, p: &crate::native::NativeProgram, hw32, rq: &[u8; 32], al: &[u8; 32], ob: &[u8; 32]| {
            let k = [0x44u8; 32];
            rules_digest_with_scoped(h, Some(p), Rules::default(), hw32, rq, &k, al, ob, &k, &k, &k, &k, None)
        };
        let baseline = [
            compute(h_site, &p_w32, true, &d_rq0, &d_al0, &d_ob0),
            compute(h_alike, &p_own_off, true, &d_rq0, &d_al0, &d_ob0),
            compute(UNLISTED, &p_own_on, true, &d_rq0, &d_al0, &d_ob0),
            compute(UNLISTED, &p_w32, true, &d_rq0, &d_al0, &d_ob0),
        ];

        let after_rq = [
            compute(h_site, &p_w32, true, &flip(d_rq0), &d_al0, &d_ob0),
            compute(h_alike, &p_own_off, true, &flip(d_rq0), &d_al0, &d_ob0),
            compute(UNLISTED, &p_own_on, true, &flip(d_rq0), &d_al0, &d_ob0),
            compute(UNLISTED, &p_w32, true, &flip(d_rq0), &d_al0, &d_ob0),
        ];
        assert_ne!(after_rq[0], baseline[0]);
        assert_eq!(after_rq[1..], baseline[1..]);

        let after_al = [
            compute(h_site, &p_w32, true, &d_rq0, &flip(d_al0), &d_ob0),
            compute(h_alike, &p_own_off, true, &d_rq0, &flip(d_al0), &d_ob0),
            compute(UNLISTED, &p_own_on, true, &d_rq0, &flip(d_al0), &d_ob0),
            compute(UNLISTED, &p_w32, true, &d_rq0, &flip(d_al0), &d_ob0),
        ];
        assert_ne!(after_al[1], baseline[1]);
        assert_eq!(after_al[0], baseline[0]);
        assert_eq!(after_al[2..], baseline[2..]);

        let after_ob = [
            compute(h_site, &p_w32, true, &d_rq0, &d_al0, &flip(d_ob0)),
            compute(h_alike, &p_own_off, true, &d_rq0, &d_al0, &flip(d_ob0)),
            compute(UNLISTED, &p_own_on, true, &d_rq0, &d_al0, &flip(d_ob0)),
            compute(UNLISTED, &p_w32, true, &d_rq0, &d_al0, &flip(d_ob0)),
        ];
        assert_ne!(after_ob[2], baseline[2]);
        assert_eq!(after_ob[..2], baseline[..2]);
        assert_eq!(after_ob[3], baseline[3]);

        let w64_base = compute(UNLISTED, &p_own_on, false, &d_rq0, &d_al0, &d_ob0);
        let w64_flip = compute(UNLISTED, &p_own_on, false, &d_rq0, &d_al0, &flip(d_ob0));
        assert_eq!(w64_flip, w64_base);
    }

    /// The decoration blur's two programs, and no other, read their table's SRV with bounds.
    #[test]
    fn bounded_scalar_reads_name_the_decoration_blur_only() {
        for h in [0xfd67_a8f1_ed9d_bd52, 0x99c7_7b68_6a2d_332c] {
            let on = Lowering { bounded_scalar_reads: true, ..Lowering::default() };
            assert_eq!(lowering_of(h), on, "{h:016x}");
        }
        assert!(!lowering_of(0xfd67_a8f1_ed9d_bd53).bounded_scalar_reads);
        assert_eq!(BOUNDED_SCALAR_READS.len(), 2);
    }

    /// The cube array samples and the rounded point samples are on for the programs named, at
    /// the place named, and for no neighbour.
    #[test]
    fn cube_arrays_and_rounded_points_are_named_programs_only() {
        for &(h, at) in CUBE_ARRAYS {
            assert_eq!(lowering_of(h), Lowering { cube_array_sample: Some(at), ..Lowering::default() });
        }
        for &h in ROUNDED_POINT_SAMPLES {
            assert!(lowering_of(h).rounded_points);
            assert!(!lowering_of(h ^ 1).rounded_points);
        }
        assert_eq!(lowering_of(0), Lowering::default());
    }

    /// Code that keeps more in group memory than its header allocates has the rules that make
    /// it do so, reads nothing past the larger size, and other code keeps the header's size.
    #[test]
    fn larger_group_memory_goes_with_replaced_code() {
        for &(len, fnv, bytes) in LDS_BYTES {
            assert!(CODE.iter().any(|r| r.len == len && r.fnv == fnv && r.every_host));
            assert_eq!(lds_rule(len, fnv), Some(bytes));
            assert_eq!(lds_rule(len, fnv ^ 1), None);
            assert!(bytes % 512 == 0 && bytes >= 3332 + 4 * 256);
        }
    }

    /// Every replacement fits in its stretch, on whole instructions' words, inside the code.
    #[test]
    fn replacements_fit_their_stretch() {
        for r in CODE {
            assert!(r.from < r.to && r.to <= r.len && r.from % 4 == 0 && r.to % 4 == 0);
            assert!(r.words.len() * 4 <= r.to - r.from, "{:x} at {:x}", r.fnv, r.from);
        }
    }

    /// The light grid's program takes the view's size while it still has the buffer that size is in, and makes a tile's four edges of it.
    #[test]
    fn a_tile_of_the_light_grid_has_its_edges_by_the_views_size() {
        let rule = CODE.iter().find(|r| r.len == 47232 && r.fnv == 0xe7e7_54db_dba2_9163).unwrap();
        // (With an end behind it: the program goes on there.)
        const S_ENDPGM: u32 = 0xBF81_0000;
        let code: Vec<u8> = rule.words.iter().chain([&S_ENDPGM]).flat_map(|w| w.to_le_bytes()).collect();
        let text: Vec<String> = crate::gfx10::decode(&code).unwrap().iter().map(|i| i.text(true)).collect();
        let at = |what: &str| text.iter().position(|t| t == what).unwrap_or_else(|| panic!("no {what} in {text:#?}"));
        assert!(at("s_buffer_load_dwordx2 s[44:45], s[16:19], 0x000044") < at("s_buffer_load_dwordx4 s[16:19], s[16:19], 0x00001c"));
        let loaded = text.iter().rposition(|t| t == "s_waitcnt lgkmcnt(0)").unwrap();
        for (size, over, edges) in [
            ("v_rcp_iflag_f32 v7, s44", "v_mul_legacy_f32 v7, lit(0x42000000), v7", ["v_mul_legacy_f32 v44, v6, v7", "v_mul_legacy_f32 v42, v5, v7 clamp"]),
            ("v_rcp_iflag_f32 v2, s45", "v_mul_legacy_f32 v2, lit(0x42000000), v2", ["v_mul_legacy_f32 v43, v4, v2", "v_mul_legacy_f32 v41, v11, v2 clamp"]),
        ] {
            assert!(loaded < at(size) && at(size) < at(over));
            assert!(edges.iter().all(|edge| at(over) < at(edge)));
        }
        // To the last byte of the stretch: nothing of the title's code is left standing half.
        assert_eq!(rule.words.len() * 4, rule.to - rule.from);
        assert_eq!(text.last().unwrap(), "s_endpgm");
    }

    /// A lighting tile's word is the same in the title's programs ([`CODE`], "Lighting tiles") and in ours in the place of
    /// some: `x | y << 9 | (flags & ~1) << 16`.
    #[test]
    fn our_programs_have_the_lighting_tiles_word_of_the_replaced_code() {
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shaders/replace");
        let (mut read, mut written) = (0, 0);
        for file in std::fs::read_dir(folder).unwrap() {
            let path = file.unwrap().path();
            if path.extension().is_none_or(|e| e != "hlsl") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let name = path.display();
            // `((word >> 9u) & 255u) << 4u` is the tile's row in pixels, `(word & 511u) << 4u` its column. (One is written by hand.)
            if text.contains("tile_x = (tile & 0x1ffu) << 4u;") {
                assert!(text.contains("tile_y = ((tile >> 9u) & 0xffu) << 4u;") && text.contains("tile_flags = (tile >> 16u) | 1u;"), "{name}");
                read += 1;
            }
            for (at, _) in text.match_indices("u) & 255u) << 4u") {
                let (before, shift) = text[..at].rsplit_once(" >> ").unwrap();
                let word = before.rsplit_once('(').unwrap().1;
                assert_eq!(shift, "9", "{name}");
                assert!(text.contains(&format!("({word} & 511u) << 4u")), "{name}");
                assert!([format!("(({word} >> 16u) & 65535u) | 1u;"), format!("({word} >> 16u) | 1u;")].iter().any(|flags| text.contains(flags)), "{name}");
                read += 1;
            }
            written += text.matches("x | (y << 9u) | ((word << 16u) & 0xFFFE0000u)").count();
            assert!(!text.contains("(y << 8u) | x | (word << 16u)"), "{name}");
        }
        assert_eq!((read, written), (15, 1));
        // Below column 256 a word tells the same as before, and from there on the column is whole.
        let word = |x: u32, y: u32, flags: u32| x | (y << 9) | ((flags << 16) & 0xFFFE_0000);
        let told = |w: u32| (w & 511, (w >> 9) & 255, (w >> 16) | 1);
        for x in 0..512 {
            for (y, flags) in [(0, 1), (134, 0x2005), (135, 0xFFFF), (255, 0x8001)] {
                assert_eq!(told(word(x, y, flags)), (x, y, flags));
            }
        }
    }

    /// The local exposure grid has [`Lowering::own_part`] on and no other detail, and its cache
    /// key takes it: with nothing else by hash, its digest would be an unlisted program's.
    #[test]
    fn the_exposure_grid_is_lowered_with_its_own_part_of_lds() {
        const GRID: u64 = 0xfd46_5200_3220_8bed;
        const UNLISTED: u64 = 0xDEAD_BEEF_CAFE_0001;
        assert_eq!(lowering_of(GRID), Lowering { own_part: true, ..Lowering::default() });
        assert_eq!(lowering_of(UNLISTED), Lowering::default());
        for host_wave32 in [false, true] {
            let digest = |h| rules_digest(h, None, Rules::default(), host_wave32, None);
            assert_ne!(digest(GRID), digest(UNLISTED), "wave32 host {host_wave32}");
        }
    }

    #[test]
    fn digest_injective_over_tables() {
        let mut all_hashes: Vec<u64> = WHOLE
            .iter()
            .map(|e| e.0)
            .chain(OWN_BARRIERS.iter().map(|e| e.0))
            .chain(IDLE_LDS_READS.iter().copied())
            .chain(ALIKE.iter().copied())
            .chain(HALF_WAVE_LDS.iter().copied())
            .chain(OWN_PART_LDS.iter().copied())
            .chain(BATCHED_LANE_READS.iter().copied())
            .chain(BOUNDED_SCALAR_READS.iter().copied())
            .chain(CUBE_ARRAYS.iter().map(|e| e.0))
            .chain(ROUNDED_POINT_SAMPLES.iter().copied())
            .chain(COUNTED_VIEWS.iter().copied())
            .chain(CHOSEN_SAMPLERS.iter().copied())
            .chain(ORDERED_VIEWS.iter().copied())
            .chain(EXCHANGED_ADDS.iter().copied())
            .chain(STRIPPED_GONE.iter().copied())
            .chain(UINT_TILE_LISTS.iter().copied())
            .chain(UINT_CASCADES.iter().copied())
            .chain(super::super::sites::table_hashes())
            .collect();
        all_hashes.sort_unstable();
        all_hashes.dedup();

        let site_digest = |h: u64| -> Option<[u8; 32]> {
            let mut f = Feed(blake3::Hasher::new());
            super::super::sites::feed(h, &mut f).then(|| *f.0.finalize().as_bytes())
        };
        let mut rows: Vec<(u64, [u8; 32])> = all_hashes
            .into_iter()
            .map(|h| (h, rules_digest(h, None, Rules::default(), false, None)))
            .collect();
        for i in 0..rows.len() {
            for j in (i + 1)..rows.len() {
                let (h1, d1) = rows[i];
                let (h2, d2) = rows[j];
                let eq_vals = rule_of(h1) == rule_of(h2)
                    && lowering_of(h1) == lowering_of(h2)
                    && idle_lds_reads_of(h1) == idle_lds_reads_of(h2)
                    && stripped_gone_of(h1) == stripped_gone_of(h2)
                    && site_digest(h1) == site_digest(h2);
                assert_eq!(d1 == d2, eq_vals, "digest equality mismatch for {h1:#018x} vs {h2:#018x}");
            }
        }
        rows.clear();
    }
}

#[cfg(test)]
mod tiled_shadow_tests {
    use super::stripped_gone_of;

    /// The nine tiled shadow programs this test names: a stripped form of any of them keeps its
    /// marks. On a 32-lane host three (`d7db57731ada919b`, `b4b0427232707598`,
    /// `abd7a22106898c66`) take lane pairs first (`Rule::LanePairs` in `WHOLE`), so for them a
    /// stripped form, and the whole stall guard in it, runs only if lane pairs refuse the
    /// program.
    const SHADOWS: [u64; 9] = [
        0xd7db57731ada919b,
        0xb4b0427232707598,
        0xabd7a22106898c66,
        0xf133e35efed2a48a,
        0x20b78ee12ecdb57d,
        0xce79e9eba7ae0348,
        0xfa0bd10a35bfef3c,
        0x922e1d0ee1e19a85,
        0xbe6ce5d849d51127,
    ];

    #[test]
    fn every_shadow_program_is_stripped_gone() {
        for h in SHADOWS {
            assert!(stripped_gone_of(h), "{h:#018x}");
        }
    }
}

#[cfg(test)]
mod cables_tests {
    use super::{CABLES, CODE, WIDER_CABLES};

    /// The word the title has there: the same instruction, but for the one register.
    const TITLES: [u32; 2] = [0x7C28_0F04; 2];

    fn text(word: u32) -> String {
        // (the decoder reads up to an s_endpgm)
        let code: Vec<u8> = [word, 0xBF81_0000].iter().flat_map(|w| w.to_le_bytes()).collect();
        crate::gfx10::decode(&code).unwrap()[0].text(true)
    }

    #[test]
    fn a_wider_cable_reckons_with_the_title_s_registers() {
        let said: Vec<_> = WIDER_CABLES.iter().flat_map(|rule| rule.words.iter().map(|&w| text(w))).collect();
        assert_eq!(said.iter().map(|s| s.trim()).collect::<Vec<_>>(), [
            "v_add_f32 v22, 1.0, v31", "v_min_f32 v22, 2.0, v22", "v_add_f32 v31, 1.0, v18", "v_min_f32 v31, 2.0, v31",
        ]);
        assert!(!CODE.iter().chain(CABLES).any(|r| WIDER_CABLES.iter().any(|w| (r.len, r.fnv) == (w.len, w.fnv))), "another rule's program");
    }

    #[test]
    fn a_cable_keeps_all_of_its_pixels() {
        let said: Vec<_> = CABLES.iter().zip(TITLES).map(|(rule, title)| (text(title), text(rule.words[0]))).collect();
        for (title, ours) in &said {
            assert!(title.ends_with("v4, v7") && *ours == title.replace("v7", "v4"), "{title}: {ours}");
        }
        for rule in CABLES {
            assert!(rule.every_host && rule.to == rule.from + 4 && rule.to <= rule.len);
            assert!(!CODE.iter().any(|r| (r.len, r.fnv) == (rule.len, rule.fnv)), "another rule's program");
        }
    }
}
