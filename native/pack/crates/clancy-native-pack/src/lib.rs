//! Makes `render.pack` from the player's own game files: every program of the game as a PC program (docs/MAKING_THE_PACK.md).
//!
//! The game's programs go through Clancy's converter (`clancy-native-shader`); for those it has a better one for, our own is taken ([`ours`]). A
//! program that cannot be made is told with its reason and left out, and the others go on.
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::io::{Read as _, Seek, SeekFrom, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Duration;

use clancy_native_shader::emit::handed::{self, Value};
use clancy_native_shader::emit::{self, HostShader};
use clancy_native_shader::{Container, FourCC, HwStage, NativeProgram};

pub mod bindings;
mod ours;

const TAG: &[u8; 8] = b"CLNPACK2";
const HEAD: u64 = 16;
const ENTRY: u64 = 56;
/// The renderer's slot of nothing behind the game's own views (`render/views.rs`, `NULL`); the arena's view is the next one.
const NULL_VIEW: u32 = 606_782;
/// The last slot of its heap.
const LAST_VIEW: u32 = 999_999;
/// Some of the game's programs nest deep.
const STACK: usize = 64 << 20;
/// Programs the list at the front of the pack has room for. (The game has some 28,000.)
const ROOM: u64 = 1 << 16;

/// The kind of card the programs are for: a pack for one kind is not right for another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Card {
    pub nvidia: bool,
    pub amd: bool,
    /// AMD's cards of the RX 6000 kind ([`is_rdna2`]), whose driver wants other care than the later ones' (`emit::set_radeon`).
    pub rdna2: bool,
    /// Those of the RX 7000 kind ([`is_rdna3`]): with more care still.
    pub rdna3: bool,
    /// The most lanes of a wave.
    pub lanes: u32,
    /// It traces rays out of ordinary programs (DXR 1.1). Else no program for it does: every ray hits nothing.
    pub rays: bool,
    /// It has barycentrics (`emit::set_host_barycentrics`): Intel's Arc A series has none.
    pub barycentrics: bool,
}

/// The end of the word for a card without rays.
const NO_RAYS: &str = "-without-rays";
/// And before that for one without barycentrics.
pub const NO_BARYCENTRICS: &str = "-without-barycentrics";
/// What stands behind the lanes of AMD's, by [`Card::rdna2`]. (Programs made before there were two kinds had nothing there: they are made again.)
const RDNA2: &str = "-rdna2";
const RDNA3: &str = "-rdna3";
const LATER: &str = "-later";

/// Whether AMD's card with this number is of the RX 6000 kind, those inside a processor among them. (0x73f0 lies between them and is a later one.)
pub fn is_rdna2(device: u32) -> bool {
    device != 0x73f0 && matches!(device, 0x73a0..=0x73ff | 0x7420..=0x743f | 0x163f | 0x1435 | 0x1681 | 0x164e | 0x13c0 | 0x1506)
}

/// Whether it is of the RX 7000 kind (Navi 31, 32 and 33), those inside a processor among them.
pub fn is_rdna3(device: u32) -> bool {
    matches!(device, 0x7440..=0x749f | 0x73f0 | 0x15bf | 0x15c8 | 0x164f | 0x1900 | 0x1901)
}

impl Card {
    /// Whether the card refuses a program for what it asks of it (`emit::asks_for_barycentrics`).
    fn refuses(self, code: &[u8]) -> bool {
        !self.barycentrics && emit::asks_for_barycentrics(code)
    }
}

impl std::fmt::Display for Card {
    /// One word, for the name of a file: `nvidia-32`, `amd-64-rdna2`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let maker = if self.nvidia { "nvidia" } else if self.amd { "amd" } else { "other" };
        let kind = if !self.amd { "" } else if self.rdna2 { RDNA2 } else if self.rdna3 { RDNA3 } else { LATER };
        write!(f, "{maker}-{}{kind}{}{}", self.lanes, if self.barycentrics { "" } else { NO_BARYCENTRICS }, if self.rays { "" } else { NO_RAYS })
    }
}

impl std::str::FromStr for Card {
    type Err = ();

    fn from_str(word: &str) -> Result<Self, ()> {
        let (word, rays) = word.strip_suffix(NO_RAYS).map_or((word, true), |word| (word, false));
        let (word, barycentrics) = word.strip_suffix(NO_BARYCENTRICS).map_or((word, true), |word| (word, false));
        let (word, rdna2) = word.strip_suffix(RDNA2).map_or((word, false), |word| (word, true));
        let (word, rdna3) = word.strip_suffix(RDNA3).map_or((word, false), |word| (word, true));
        let (word, later) = word.strip_suffix(LATER).map_or((word, false), |word| (word, true));
        let (maker, lanes) = word.split_once('-').ok_or(())?;
        if u8::from(maker == "amd") != u8::from(rdna2) + u8::from(rdna3) + u8::from(later) {
            return Err(());
        }
        let lanes = lanes.parse().map_err(|_| ())?;
        matches!(maker, "nvidia" | "amd" | "other").then_some(Self { nvidia: maker == "nvidia", amd: maker == "amd", rdna2, rdna3, lanes, rays, barycentrics }).ok_or(())
    }
}

/// The renderer's number of a stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Stage {
    Quad = 0,
    Vertex = 1,
    Pixel = 2,
    Compute = 3,
    Mesh = 4,
}

/// A program for the pack.
pub struct Made {
    pub hash: u64,
    pub stage: Stage,
    pub bindings: Vec<u8>,
    pub code: Vec<u8>,
    /// It is one we wrote.
    pub ours: bool,
    /// Its form: [`USUAL`], [`JOINED`] or [`PLAIN`].
    pub form: u8,
}

pub const USUAL: u8 = 0;
/// Half of a pair that hands on only what is read: a pixel program under its hash, or a mesh program under a key ([`numbered`]). What it binds
/// stands with the usual form.
pub const JOINED: u8 = 2;
/// A program of [`REFUSED`] without the pack's own clean-up (`emit::without_lean`), for a driver that refuses its usual form. Its code alone: what
/// it binds stands with that.
pub const PLAIN: u8 = 3;
/// A pixel program that leaves pixels out by their depth and not by `discard` (`emit::with_kills_by_depth`), for RX 7000 cards. Its code alone, as
/// with that one; the renderer takes it for pipelines whose test of the depth allows it.
pub const BY_DEPTH: u8 = 4;

/// The 32 forms of the pass that gathers the light of lamps. Some older drivers of NVIDIA's refuse all of them on RTX 30 and 40 cards, at every start
/// (0x8007000E after a fifth of a second; Windows' word for it is memory, of which there is enough). The same drivers take them from Clancy's classic
/// way, whose converter does not run that clean-up.
const REFUSED: [u64; 32] = [
    0x0679_6b9a_23b4_a7b1, 0x0d6e_8ac9_3cce_a91b, 0x13f1_8b27_1bfd_aca6, 0x1ac5_f634_86c4_698b,
    0x20ab_5ea4_4cad_8dca, 0x2d1a_812e_23c2_b70f, 0x2dc1_a067_9103_6e46, 0x4a88_a973_2b2f_30c4,
    0x4c97_c2ac_777e_bc3c, 0x4c9c_d93d_98b9_347f, 0x4fed_4bf6_248d_bea2, 0x5429_17a7_b1af_4dcd,
    0x5b91_9f37_8a79_b1a1, 0x5e19_7ce9_5da2_d6ad, 0x6697_dff1_5287_e544, 0x7398_df71_d31f_c190,
    0x782e_8e19_cfa2_1ce1, 0x7a07_1f90_6f98_311b, 0x8d08_99ce_5fcf_72a7, 0x9523_3550_c259_a69e,
    0x962a_7cfc_5520_cf4f, 0x9c15_f00b_c280_65f6, 0xa998_3f75_e1e9_74a1, 0xab8b_d5a9_904b_af76,
    0xb461_7349_31c9_23ed, 0xb90a_d53e_a8b0_86b0, 0xc5c4_a7e3_1b5a_a399, 0xd193_4235_b4c1_a802,
    0xdafa_edf3_b3cf_3c09, 0xe510_f34f_4e2a_badb, 0xe71c_92f2_a86c_8760, 0xfb25_1bdc_3c45_0bd3,
];

/// The same for AMD's: the program that chooses the rays of the indirect light. A driver of an RX 9070 (32.0.31041.1004) crashes on it, and without it
/// that light is what its buffers held before: trees and grass are red and magenta.
/// And one of the particles', which the compiler of a newer one (32.0.32031.5009, RX 9070 XT) does not get through.
const REFUSED_BY_AMD: [u64; 2] = [0x39f0_e9ae_b156_a61c, 0xc1ee_e35d_bc50_a9ef];

fn refused_by(card: Card) -> &'static [u64] {
    match card {
        Card { nvidia: true, .. } => &REFUSED,
        Card { amd: true, .. } => &REFUSED_BY_AMD,
        _ => &[],
    }
}

/// One that could not be made. `stage` is not known of what is no program at all.
#[derive(Clone, Debug)]
pub struct Missing {
    pub hash: u64,
    pub stage: Option<Stage>,
    pub why: String,
}

#[derive(Default, Debug)]
pub struct Went {
    /// How many of each stage, by its number, and how many of all are ours.
    pub made: [usize; 5],
    pub ours: usize,
    /// Joined forms, of mesh and of pixel programs.
    pub joined: usize,
    /// Plain forms.
    pub plain: usize,
    /// Forms that leave pixels out by their depth.
    pub by_depth: usize,
    /// Of all, those a start before this one had made.
    pub kept: usize,
    /// Of all, those the pack of the version before had, which come out the same.
    pub taken: usize,
    pub missing: Vec<Missing>,
}

/// Every different container in the files of the game in folder `game`, with its [`hash`], in one order whichever thread was first.
pub fn of_game(game: &Path, threads: usize) -> std::io::Result<Vec<(u64, Vec<u8>)>> {
    of_game_where(game, threads, |_| true)
}

/// Those of [`of_game`] whose programs have a raw form ([`has_raw`]).
pub fn of_game_raw(game: &Path, threads: usize) -> std::io::Result<Vec<(u64, Vec<u8>)>> {
    of_game_where(game, threads, has_raw)
}

fn of_game_where(game: &Path, threads: usize, wanted: impl Fn(u64) -> bool + Sync) -> std::io::Result<Vec<(u64, Vec<u8>)>> {
    let all = Mutex::new(Vec::new());
    clancy_native_archive::each(&clancy_native_archive::files(game)?, threads, |s| {
        if !wanted(s.hash) {
            return;
        }
        let one = (s.hash, s.container.to_vec());
        all.lock().unwrap_or_else(|e| e.into_inner()).push(one);
    })?;
    let mut all = all.into_inner().unwrap_or_else(|e| e.into_inner());
    all.sort_unstable_by_key(|c| c.0);
    Ok(all)
}

/// What a program is called: as the renderer does (`render/created.rs`).
pub fn hash(container: &[u8]) -> u64 {
    u64::from_be_bytes(*blake3::hash(container).as_bytes().first_chunk().expect("thirty-two are more"))
}

static CLEANED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether AMD's cards after the RX 7000 get the shorter programs of the RX 6000 and RX 7000 kinds too ([`Card::tidied`]): on trial, for the tool alone.
pub fn set_cleaned(on: bool) {
    CLEANED.store(on, std::sync::atomic::Ordering::Relaxed);
}

impl Card {
    /// Whether its programs go through the clean-up alone (`emit::set_tidy`).
    fn tidied(self) -> bool {
        self.rdna2 || self.rdna3 || self.amd && CLEANED.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// Says for which card programs are made from now on, in the whole process, and how the renderer lays out its heap.
pub fn set_card(card: Card) {
    emit::set_view_heap_limit(LAST_VIEW);
    emit::set_view_title_limit(NULL_VIEW);
    emit::set_no_root_lists();
    emit::set_no_rr();
    emit::set_host_nvidia(card.nvidia);
    emit::set_host_amd(card.amd);
    let radeon = if card.rdna2 { emit::Radeon::Rdna2 } else if card.rdna3 { emit::Radeon::Rdna3 } else { emit::Radeon::Later };
    emit::set_radeon(card.amd.then_some(radeon));
    emit::set_wider_cables(card.rdna3);
    // (A card of neither maker's is one of Intel's; for another these forms are as right.)
    emit::set_intel(!card.nvidia && !card.amd);
    // (Intel's Arc A series has none, and refused two programs in five for asking.)
    emit::set_host_sparing_barycentrics(!card.nvidia && !card.amd || !card.barycentrics);
    emit::set_host_barycentrics(card.barycentrics);
    emit::set_host_max_wave(card.lanes);
    // (Compared with a ready pack's on this kind of card alone.)
    emit::set_lean(card.nvidia);
    emit::set_tidy(card.tidied());
    // (Without them such a card refuses a program that has one, whatever else that does.)
    emit::set_host_ray_queries(card.rays);
}

fn native(container: &[u8]) -> Result<NativeProgram, String> {
    let c = Container::parse(container).map_err(|e| e.to_string())?;
    let part = c.part(FourCC::DXIL).ok_or("no program in it")?;
    let all = clancy_native_shader::native_programs(part.data).map_err(|e| e.to_string())?;
    all.into_iter().find(|p| matches!(p.stage, HwStage::Vs | HwStage::Ps | HwStage::Cs | HwStage::Ms)).ok_or_else(|| "no program of a stage the renderer has".to_owned())
}

/// Runs a step of the converter; a panic in it is that program's fault alone.
fn guarded<T>(f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|e| {
        let said = e.downcast_ref::<String>().map(String::as_str).or_else(|| e.downcast_ref::<&str>().copied());
        Err(format!("the converter gave up: {}", said.unwrap_or("no reason")))
    })
}

/// Runs `f` with what a program names at fixed places of its tables in the root signature, or with all of it behind the tables' lists: the
/// renderer serves both. In either, lanes that take turns in a loop ask their own half of the console's wave alone (`emit::with_own_turns`).
fn bound<R>(rooted: bool, f: impl FnOnce() -> R) -> R {
    emit::with_own_turns(|| emit::with_rooted(rooted, || emit::with_tables(rooted, f)))
}

/// Programs whose reads of group memory stay inside it in the lanes without work too (`emit::with_idle_lds_reads`), beside those the converter
/// has such a rule for itself. All in which such a lane's address is what its register last held (a float's bits, or a row of the picture): what a
/// card does at such a read is its own affair. Among them is the shadow mask builder with the hair looked up in the picture, for whole tiles
/// (0x2889) and for those with hair alone (0x888a). The engine takes these two in place of the usual ones, which have the rule, with some of the
/// shadow settings raised; a card stopped for good in the second.
const IDLE_READS: [u64; 26] = [
    0x070a_5e1b_3f1b_d670, 0x0ffd_3b91_1e35_e7d0, 0x105a_79da_d3c5_dfbf, 0x1127_6d0c_8bbe_180a, 0x1e39_de85_388c_6540, 0x24a8_3bd1_f400_880f,
    0x2889_c213_28c6_9e58, 0x2da4_beb3_8650_9b77, 0x38a6_5783_327c_30b6, 0x3931_481a_3e2f_f49f, 0x3b4f_6eb5_edb7_9848, 0x3c9d_23fa_83d6_3d43,
    0x3eed_5349_5087_63fb, 0x4031_c6c0_5fa7_ec48, 0x407d_9e8a_4dae_72e5, 0x5787_51e8_c166_1b17, 0x5c62_24a6_bc3a_4066, 0x6b1e_c09d_ad51_d662,
    0x7031_554d_409c_394f, 0x888a_f37a_584a_cf98, 0x926c_46ba_b3b8_6bd6, 0x95ef_e597_345a_9e17, 0x98fe_f92f_7a6d_825e, 0x9b0e_0aa2_2013_6c9b,
    0xb208_a056_b297_b48d, 0xc41e_e784_53b1_eed8,
];

/// The program with a group's wait in a loop its lanes leave one after the other (`emit::with_own_turns`): the projected decals' tiles.
const TURNS: u64 = 0x1f1f_bd86_759b_3da2;

/// Programs that count in a table's buffer of 32-bit integers which they also read by its format (`emit::with_typed_counts`): the renderer's view
/// of such a buffer is a typed one, and what a card does at a raw count through that is its own affair. Among them are all the shadow mask
/// builders, which count the rays they ask for: most once for a tile; those of [`IDLE_READS`] that look the hair up in the picture once for every
/// light, and a card stopped for good in one of them with that rule too.
const COUNTS: [u64; 29] = [
    0x002e_93a6_cc2a_a355, 0x07c9_3bfb_77fe_cebb, 0x0a5e_cfee_6b79_e13b, 0x0e64_f14f_ae06_0d04, 0x12b0_005a_30bc_18a9, 0x208e_39fa_fbdf_639d,
    0x2889_c213_28c6_9e58, 0x29cb_081b_31c4_db70, 0x321c_c098_721d_9ca3, 0x3a3c_2b3f_2364_d207, 0x4760_8b6c_1315_2cd1, 0x4e81_6e1e_f600_ddcf,
    0x559d_9f01_84e1_5fe3, 0x5a51_983c_7d66_607b, 0x5cf0_0dc3_9042_edaf, 0x5ff1_c28e_b259_04c0, 0x68c2_568a_d0d4_f2eb, 0x715d_a27a_0501_263f,
    0x888a_f37a_584a_cf98, 0x96cc_b14e_f981_fd85, 0x9db6_8c45_6da0_163f, 0xb53d_d5ba_ea7a_c7da, 0xba8d_7e91_86d1_3c60, 0xbc76_c37f_9fa3_672b,
    0xd1cd_aec0_1e13_4e40, 0xdbdb_f362_9872_7135, 0xe4a6_014f_583d_79c2, 0xe6ac_855a_4cdd_b16d, 0xeb9a_057a_81d1_8c42,
];

/// Programs in which the two halves of a console wave go by one answer where they load for themselves what a branch asks and wait for each other
/// behind it (`emit::with_agreed_branches`): the shadow mask builders, which go through the list of lights. The title's processor writes one of two
/// such lists while the card may still read the other, and a half that found another number there than its other half left that waiting for good.
const AGREED: [u64; 5] =
    [0x0a5e_cfee_6b79_e13b, 0x12b0_005a_30bc_18a9, 0x2889_c213_28c6_9e58, 0x888a_f37a_584a_cf98, 0xbc76_c37f_9fa3_672b];

/// The program that puts freed places of the visibility heap together, both builds of it. It goes as many rounds as the number of its lists has
/// bits, with a wait of the whole group in each, and takes that number from the frame's constants without a look: of 0 the lowest set bit is -1,
/// and it goes 4,294,967,295 rounds. No card gets through with that. (`emit::with_first_bits_of_nothing`: none then, and there is nothing to do.)
const ROUNDS: [u64; 2] = [0x8bb2_72e7_63f7_6148, 0x91ca_f91c_fd11_d512];

/// The programs that write and read the lists of lighting tiles, whose word has room for wider pictures now (the converter's own rules:
/// `by_hash/code.rs`, "Lighting tiles"). All or none: a list of the one kind means nothing to a program of the other.
const TILES: [u64; 34] = [
    0x1250_dc06_56b3_c091, 0x1782_9ac7_1aab_4e8d, 0x191e_caed_66ee_a3b1, 0x1d44_a723_bdeb_bf27, 0x20b7_8ee1_2ecd_b57d, 0x2219_25bf_9ed4_e06e,
    0x22f3_f0f7_4693_bff9, 0x240c_b516_c1af_0bc3, 0x31d7_0320_7b51_549a, 0x466e_c41d_3f9d_24c0, 0x4e9b_58cc_637d_9272, 0x534b_3645_dd34_4ab2,
    0x56f3_bf2d_9388_e5a7, 0x65de_113e_23fa_4fdd, 0x693d_1d78_7d4a_22eb, 0x7ec1_22fc_9eed_f367, 0x804b_342c_b4b9_d1e9, 0x8137_8347_8ebb_80e6,
    0x922e_1d0e_e1e1_9a85, 0xa1b2_0bc4_7e3c_9597, 0xa41f_0b55_3a07_e79d, 0xab54_55fc_6abb_804f, 0xabd7_a221_0689_8c66, 0xafee_a48b_bb99_13ad,
    0xb4b0_4272_3270_7598, 0xb8f3_f797_9d6b_bc50, 0xbe6c_e5d8_49d5_1127, 0xce79_e9eb_a7ae_0348, 0xd7db_5773_1ada_919b, 0xe8c9_6235_8d86_2e3f,
    0xf133_e35e_fed2_a48a, 0xfa0b_d10a_35bf_ef3c, 0xfb51_5ca9_5d69_4c18, 0xffd9_788b_a9fe_c033,
];

/// The program that writes the light grid, by the view's true size now (the converter's own rules: `by_hash/code.rs`, "Light grid").
const GRID: u64 = 0x5ad3_a82b_1c3c_c63a;

/// The program that sorts a tile's lights, which takes those past the sixteenth now (the converter's own rules: `by_hash.rs`, `UNCOUNTED`).
const LIGHTS: u64 = 0x2620_6188_6907_2a85;

/// Pixel programs that come out otherwise on AMD's cards: each half of their wave of 64 is a wave of the console's by itself (`lower.rs`,
/// `console_halves`).
const HALVES: [u64; 105] = [
    0x0315_862f_18c6_3cde, 0x0602_f7dd_686d_2ea5, 0x199e_75ff_2823_5d36, 0x1a89_8cff_1439_a4d3, 0x1ada_7b61_5347_194e, 0x21b1_8a67_0244_3bc8,
    0x2575_c9e7_9be8_946e, 0x2815_4130_6c6f_fb13, 0x287b_6e8b_e185_4360, 0x2a93_0df5_8f8c_f238, 0x2cab_ecf5_6a3a_cbae, 0x2e94_74b3_937d_9417,
    0x2f19_669b_3079_6990, 0x2fa9_46df_fa33_2fc9, 0x33ba_bb57_7a89_3ce0, 0x34a7_3152_49aa_0bae, 0x3575_0484_3992_b816, 0x364b_e741_0ace_d513,
    0x3834_c883_bf69_348a, 0x3c07_5f85_3fc3_189b, 0x3c8a_e22b_2c87_dcf4, 0x44b3_8d7d_930c_949a, 0x469e_1624_1b53_ebae, 0x47d5_4e1c_5bd0_8e8f,
    0x4a0a_1cd6_5440_f208, 0x4a2b_54a7_5b9a_bb7c, 0x4cbc_cf3e_acf5_0e58, 0x4e13_872c_3f5c_a37c, 0x4f3a_835d_323a_bd2b, 0x5311_8436_5bd2_fc55,
    0x5759_205d_2f00_8e7e, 0x59bb_02e0_2e41_9dd1, 0x6488_37d2_626c_2191, 0x669b_2530_6c10_4ad2, 0x683c_a242_b867_aa29, 0x6a85_6999_a2b1_652f,
    0x6ae4_4005_bc93_6404, 0x6b7f_e80f_2f2d_eff5, 0x6c09_765f_5537_ddb4, 0x6de6_ec74_66c3_ad43, 0x6ea0_1a4a_7c37_c36f, 0x6fb6_b6a1_8cf1_7b90,
    0x7179_c9b9_34e2_9bc2, 0x7264_36ca_4d0a_c4ba, 0x72dc_f1e7_25d8_88ff, 0x739e_e1e6_e716_321c, 0x7632_bd09_75c7_ee70, 0x7637_6a2e_e6c5_3ffe,
    0x778d_28e2_911d_393e, 0x79b8_290e_c0c7_1163, 0x7a92_1f1f_c49c_cb80, 0x7c40_ac00_efe0_2130, 0x7c86_d1dd_a72a_fa1d, 0x7ebc_3618_1377_dba5,
    0x7fef_d4d4_8e21_bfeb, 0x8270_a008_02a0_d2df, 0x84d9_c872_bb37_b4f8, 0x8a11_28be_25b9_dd59, 0x8d01_f757_c456_b5fe, 0x8e88_c6b0_85f5_e209,
    0x9230_e8ad_38c7_7910, 0x9763_863a_d4cd_2579, 0x998b_d600_41b8_f357, 0x9d80_444a_8097_8056, 0x9ff8_d30a_bf3f_4730, 0xa419_1e88_4291_70fe,
    0xa672_86e8_fda2_1d9e, 0xa79b_53dc_64db_c6b9, 0xa9d7_a405_36fa_2c90, 0xb763_08c9_24bd_48b0, 0xb79b_91d3_b772_6879, 0xb8df_7500_2154_4608,
    0xbaa2_2974_930c_99c4, 0xbeb1_1819_f612_6834, 0xbf72_78cd_8d6d_6ff3, 0xc008_de68_e24f_3a24, 0xc0aa_0dde_c5e1_1cff, 0xc759_d9e1_3048_91ed,
    0xc8ca_11c9_9d7b_b861, 0xca93_2828_35cc_f568, 0xcdeb_13e0_fa34_536d, 0xce89_57f4_e35c_ac0d, 0xd261_1f8e_d9dc_581d, 0xd321_8e1f_ab9a_8401,
    0xd356_00d6_52bd_0a9d, 0xd486_baaa_40ad_5e45, 0xd818_fce9_47d3_ea1d, 0xd85f_296e_a9ad_e00b, 0xd9bf_bded_2dfc_c56f, 0xdb6b_70c6_1137_8c2f,
    0xdc13_e31f_a63f_40f0, 0xdd98_419e_b738_db95, 0xde38_b6e2_eeac_ddbb, 0xe030_4d9c_ad45_bf75, 0xe47a_e009_449b_3457, 0xe54a_20a0_47d5_beb2,
    0xe57c_072d_3369_fb39, 0xe800_a867_5c50_2223, 0xef24_7abe_09f3_4890, 0xef3c_2655_9cad_6bc2, 0xf10b_00f7_ff0c_8c7b, 0xf265_3a22_eefb_0819,
    0xf27a_7c7f_f03a_76a0, 0xf935_4d67_704e_0401, 0xfba3_9a12_a598_b64c,
];

/// Compute programs that come out otherwise on AMD's cards: the seven that walk structures for rays, which were ours, and the skinning's.
const RADEONS: [u64; 8] = [
    0x0873_f80d_d84a_3c5c, 0x32ed_072b_9f84_5048, 0x3592_426e_3e91_42d8, 0x36f0_4a4e_d0ad_1d9b, 0xb58e_b3ca_6ee4_6427, 0xdd24_ff46_af3a_e6ee,
    0xf22a_76fc_b967_ee59, 0xf607_780a_a8e5_02d0,
];

/// The forms of the pass that gathers the light in fog and clouds, one for each kind of tile. They count exactly (`emit::with_exact_floats`): with
/// the quick sums one of them (90f66a7ce8cd6085, which only rain asks for) gave the first four points of a tile a blue hundreds of times too bright
/// on AMD's cards, and the glow around bright points made rows of purple and blue lights of them on the horizon. Which of the sums it is nobody has
/// found out; the others are made of the same parts.
const EXACT: [u64; 32] = [
    0x0184_869d_6e47_e5fa, 0x037b_a4fa_5aec_bf89, 0x0a4e_ca09_cad1_51c0, 0x26cf_79a8_14c4_a7c8,
    0x2862_e80a_e0bf_bd1f, 0x481d_8caa_494c_661c, 0x5d31_643f_fcd8_4085, 0x756f_a3f4_e4b4_e935,
    0x776d_835d_a5ff_a646, 0x7c14_19b5_888b_6d38, 0x84ea_fa50_504b_c9ef, 0x85f8_e9ab_a7fd_e2a6,
    0x87df_9971_1607_dd60, 0x8a7b_6807_6089_f7a8, 0x8bbc_bda6_008e_aa37, 0x90f6_6a7c_e8cd_6085,
    0x915e_d81e_a580_a276, 0x919b_afe0_17d5_9512, 0x9c66_37ef_8c1f_1d96, 0xa764_02b7_1586_13cf,
    0xb307_7d23_eaff_71b8, 0xb493_9788_e50c_1ed7, 0xbba9_0b2f_0ff2_eada, 0xbc6c_a78d_5425_c179,
    0xc331_4946_6b53_52ed, 0xc7fe_ccae_4e01_e454, 0xce30_cb33_0ef3_4306, 0xdb18_772f_ff8e_2c62,
    0xdd1a_1a81_67ae_636e, 0xdf3a_ef23_e6df_0b24, 0xe500_8781_a83e_9e6d, 0xede5_9e0c_382b_d4d9,
];

/// The programs with a place in the heap that they keep within 16 bits themselves and all lanes have together: painted weapons among them. On AMD's cards
/// they cut it to those again behind the first lane's read (`views_of_the_first_lane` of the converter).
const SHORT_PLACES: [u64; 3] = [0x0125_0e3b_d6a6_fb99, 0x0c99_5954_a349_7528, 0x1ab9_a55b_284f_f72c];

/// The program that places the light probes and sends out their rays: it asks its eight cells in a loop (`by_hash/code.rs`, "Light probes").
const PROBES: u64 = 0x39f0_e9ae_b156_a61c;

/// The compute programs with a loop that is left by its own end at the limit now, not out of the middle of the program (`emit/leave.rs`), as the
/// converter's prints told them apart for four kinds of card.
static LOOPS: [u64; 1310] = include!("loops.rs");

/// The overhead cables in the sun's shadow maps: thicker than the title has them ("the overhead cables' sun shadows" in the converter's `by_hash/code.rs`).
const CABLE_SHADOWS: [u64; 3] = [0x7eef_b872_d56b_b1d8, 0x86d0_6db8_8ef2_7ba7, 0x926e_9592_2941_5c17];

/// The overhead cables themselves, their straight pieces: wider on RX 7000 cards (`WIDER_CABLES` in the converter's `by_hash.rs`).
const CABLE: u64 = 0x38ad_582f_523f_d7cf;

/// The march through the volumetric fog for fifteen of its 32 kinds of tile, which is ours on NVIDIA's cards (one source,
/// `shaders/replace/fog_tiles.hlsli`, `alone` in the `.tabled` files). The other cards' are as they were.
const FOG_TILES: [u64; 15] = [
    0xc7fe_ccae_4e01_e454, 0xbc6c_a78d_5425_c179, 0x8bbc_bda6_008e_aa37, 0x915e_d81e_a580_a276, 0x2862_e80a_e0bf_bd1f,
    0xdf3a_ef23_e6df_0b24, 0x90f6_6a7c_e8cd_6085, 0x84ea_fa50_504b_c9ef, 0x8a7b_6807_6089_f7a8, 0x776d_835d_a5ff_a646,
    0x87df_9971_1607_dd60, 0x85f8_e9ab_a7fd_e2a6, 0xdb18_772f_ff8e_2c62, 0x481d_8caa_494c_661c, 0xa764_02b7_1586_13cf,
];

/// Whether the converter makes program `hash` otherwise than for the pack of a version before.
fn anew(hash: u64) -> bool {
    hash == LIGHTS || hash == PROBES || emit::lean() && FOG_TILES.contains(&hash) || hash == CABLE || emit::draws_cables(hash) || CABLE_SHADOWS.contains(&hash) || LOOPS.binary_search(&hash).is_ok() || emit::host_nvidia() && emit::leaves_endless_light_out(hash) || emit::host_amd() && (HALVES.contains(&hash) || SHORT_PLACES.contains(&hash) || RADEONS.contains(&hash)) || COUNTS.contains(&hash) || TILES.contains(&hash) || AGREED.contains(&hash) || ROUNDS.contains(&hash) || EXACT.contains(&hash) || hash == GRID || emit::has_thirds(hash) || emit::has_wide_lens(hash) || emit::has_told_strands(hash)
}

/// Runs `f` with the rules for program `hash` alone.
fn by_program<R>(hash: u64, f: impl FnOnce() -> R) -> R {
    emit::with_idle_lds_reads(IDLE_READS.contains(&hash), || {
        emit::with_typed_counts(COUNTS.contains(&hash), || {
            emit::with_agreed_branches(AGREED.contains(&hash), || emit::with_first_bits_of_nothing(ROUNDS.contains(&hash), || emit::with_exact_floats(EXACT.contains(&hash), f)))
        })
    })
}

/// Whether program `hash` has a raw form: for Ray Reconstruction, which wants every ray of a frame as it is, the reflections' rays get numbers of
/// their own for each pixel and frame, and none is left out. The programs of the light have one whose random numbers go through their places in
/// order.
pub fn has_raw(hash: u64) -> bool {
    emit::has_raw_rays(hash) || ours::has_raw(hash)
}

/// The program of `container` as the renderer wants it, a pixel program also with the quad mask. A mesh program that hands on more than a
/// PC's may hands on the position alone; [`joined`] makes its others. `behind_mesh`: a pixel program that may stand behind a mesh program
/// ([`behind_meshes`]). ([`set_card`] first.)
pub fn program(hash: u64, container: &[u8], behind_mesh: bool) -> Vec<Result<Made, Missing>> {
    form(hash, container, false, behind_mesh)
}

/// The raw form of a program that has one ([`has_raw`]).
pub fn raw_program(hash: u64, container: &[u8]) -> Vec<Result<Made, Missing>> {
    if !has_raw(hash) {
        return vec![Err(Missing { hash, stage: None, why: "it has no raw form".to_owned() })];
    }
    form(hash, container, true, false)
}

/// Our own code for a program, in the form that takes its things from root tables where the translation beside it has all that form was written for, else
/// in the one that finds them in the heap: a program less in the pack is worse than a slower one.
fn put_own(
    own: &ours::Ours,
    tabled: impl FnOnce() -> Result<HostShader, String>,
    heap: impl FnOnce() -> Result<HostShader, String>,
) -> Result<(HostShader, Vec<bindings::Structure>), String> {
    if own.has_registers()
        && let Ok(host) = tabled().and_then(|host| own.put_into_registers(host))
    {
        return Ok((host, Vec::new()));
    }
    own.put_into(heap()?)
}

fn form(hash: u64, container: &[u8], raw: bool, behind_mesh: bool) -> Vec<Result<Made, Missing>> {
    let native = match guarded(|| native(container)) {
        Ok(native) => native,
        Err(why) => return vec![Err(Missing { hash, stage: None, why })],
    };
    let translated = |quad: bool, rooted: bool| {
        let made = || if quad { emit::translate_quad_masked(container) } else { emit::translate(container) };
        let bound = || by_program(hash, || emit::with_unknown_rows(behind_mesh, || bound(rooted, made)));
        guarded(|| if raw && emit::has_raw_rays(hash) { emit::with_raw_rays(bound) } else { bound() }.map_err(|e| e.to_string()))
    };
    let whole = |stage| -> Result<Made, Missing> {
        let made = || -> Result<Made, String> {
            let finish = |host: HostShader, structures: &[bindings::Structure], ours| {
                Ok(Made { hash, stage, bindings: bindings::written(&host, &native, structures)?, code: host.dxil, ours, form: USUAL })
            };
            // (With the quad mask it is the translation's: ours leave no pixels out.)
            let own = ours::of(hash, native.stage).filter(|_| stage != Stage::Quad);
            let of_raw = own.filter(|_| raw).map(|own| own.raw().ok_or("ours has no raw form")).transpose()?;
            match of_raw.as_ref().or(own) {
                Some(own) => {
                    let (host, structures) = put_own(
                        own,
                        || translated(false, true),
                        || translated(false, false).or_else(|why| own.interface(&native).map_err(|e| format!("{why}; {e}"))),
                    )?;
                    finish(host, &structures, true)
                }
                None if stage == Stage::Mesh && too_much(container)? => finish(handed::with(Vec::new(), || translated(false, true))?, &[], false),
                None => finish(translated(stage == Stage::Quad, true)?, &[], false),
            }
        };
        made().map_err(|why| Missing { hash, stage: Some(stage), why })
    };
    match native.stage {
        HwStage::Vs => vec![whole(Stage::Vertex)],
        HwStage::Ms => vec![whole(Stage::Mesh)],
        HwStage::Cs => vec![whole(Stage::Compute)],
        _ => vec![whole(Stage::Pixel), whole(Stage::Quad)],
    }
}

/// The plain form of program `hash`, whose usual form is `usual`: only where the renderer can bind the same for it.
fn plain(hash: u64, container: &[u8], usual: &Made) -> Result<Made, Missing> {
    let made = || {
        let native = guarded(|| native(container))?;
        let translate = || by_program(hash, || emit::translate(container));
        let host = guarded(|| emit::without_lean(|| bound(true, translate)).map_err(|e| e.to_string()))?;
        if bindings::written(&host, &native, &[])? != usual.bindings {
            return Err("its plain form binds something else".to_owned());
        }
        Ok(Made { hash, stage: usual.stage, bindings: Vec::new(), code: host.dxil, ours: false, form: PLAIN })
    };
    made().map_err(|why| Missing { hash, stage: Some(usual.stage), why })
}

/// The forms of pixel program `hash` that leave pixels out by their depth, whose usual ones are `usual`: none where it leaves none out (the quad mask
/// aside), or cannot be made so.
fn by_depth(hash: u64, container: &[u8], usual: &[&Made]) -> Vec<Result<Made, Missing>> {
    let made = |usual: &Made| -> Result<Option<Made>, String> {
        let native = guarded(|| native(container))?;
        let quad = usual.stage == Stage::Quad;
        let translate = || by_program(hash, || bound(true, || if quad { emit::translate_quad_masked(container) } else { emit::translate(container) }));
        let Some(host) = guarded(|| Ok(emit::with_kills_by_depth(translate)))? else { return Ok(None) };
        let host = host.map_err(|e| e.to_string())?;
        if bindings::written(&host, &native, &[])? != usual.bindings {
            return Err("its form by the depth binds something else".to_owned());
        }
        Ok(Some(Made { hash, stage: usual.stage, bindings: Vec::new(), code: host.dxil, ours: false, form: BY_DEPTH }))
    };
    let mut out = Vec::new();
    // (The one without the quad mask first: it says whether there is anything to do.)
    for stage in [Stage::Pixel, Stage::Quad] {
        let Some(usual) = usual.iter().find(|m| m.stage == stage) else { break };
        match made(usual) {
            Ok(Some(made)) => out.push(Ok(made)),
            Ok(None) => break,
            Err(why) => out.push(Err(Missing { hash, stage: Some(stage), why })),
        }
    }
    out
}

fn too_much(container: &[u8]) -> Result<bool, String> {
    guarded(|| handed::too_much(container).map_err(|e| e.to_string()))
}

/// The key of the `n`th joined form of mesh program `hash` that a pack made here has, as `render/joined.rs` looks for it.
pub fn numbered(hash: u64, n: u32) -> u64 {
    hash ^ u64::from_le_bytes(*blake3::hash(&n.to_le_bytes()).as_bytes().first_chunk().expect("thirty-two are more"))
}

/// A program that may stand in a pair.
struct Whole<'c> {
    container: &'c [u8],
    /// What its usual form binds, by its stage; the renderer binds that for its other form too.
    binds: Vec<(Stage, Vec<u8>)>,
    /// The values it hands on (a mesh program) or takes (a pixel program), as the console's program declares them.
    declares: Vec<Value>,
    /// Those a pixel program reads.
    reads: Vec<Value>,
}

/// One half of a pair to make: a mesh or a pixel program with only what is read.
struct Half<'a> {
    hash: u64,
    stage: Stage,
    of: &'a Whole<'a>,
    reads: &'a [Value],
}

impl Half<'_> {
    fn made(&self) -> Result<Made, Missing> {
        let made = || -> Result<Made, String> {
            let container = self.of.container;
            let usual = self.of.binds.iter().find(|b| b.0 == self.stage).ok_or("its usual form is missing")?;
            let native = guarded(|| native(container))?;
            let translate = || if self.stage == Stage::Quad { emit::translate_quad_masked(container) } else { emit::translate(container) };
            let bound = || emit::with_unknown_rows(self.stage != Stage::Mesh, || bound(true, translate));
            let host = handed::with(self.reads.to_vec(), || guarded(|| bound().map_err(|e| e.to_string())))?;
            if bindings::written(&host, &native, &[])? != usual.1 {
                return Err("it binds something else than the usual form".to_owned());
            }
            Ok(Made { hash: self.hash, stage: self.stage, bindings: Vec::new(), code: host.dxil, ours: false, form: JOINED })
        };
        made().map_err(|why| Missing { hash: self.hash, stage: Some(self.stage), why: format!("half of a pair: {why}") })
    }
}

/// The pairs that need it, of `large` (mesh programs that hand on too much) and `pixels`: each mesh program once for every set of values read
/// behind it, and each pixel program once.
///
/// Which programs the game puts together stands in its pipelines, and at a first start nobody has seen those. But the game compiles the two
/// of a pair together: the pixel program declares the very values the mesh program hands on. That finds all 85 pairs a list of 99,168 of its
/// pipelines has, and some that never come.
fn pairs<'a>(large: &'a BTreeMap<u64, Whole<'a>>, pixels: &'a BTreeMap<u64, Whole<'a>>, missing: &mut Vec<Missing>) -> Vec<Half<'a>> {
    let mut by_values: BTreeMap<&[Value], Vec<u64>> = BTreeMap::new();
    pixels.iter().for_each(|(&hash, p)| by_values.entry(&p.declares).or_default().push(hash));
    let (mut out, mut behind) = (Vec::new(), BTreeSet::new());
    for (&hash, of) in large {
        let mut forms = BTreeMap::new();
        for pixel in by_values.get(&of.declares[..]).into_iter().flatten() {
            match guarded(|| handed::columns(of.container, &pixels[pixel].reads).map_err(|e| e.to_string())) {
                Ok(columns) => {
                    forms.entry(columns).or_insert(&pixels[pixel].reads[..]);
                    behind.insert(*pixel);
                }
                Err(why) => missing.push(Missing { hash, stage: Some(Stage::Mesh), why }),
            }
        }
        out.extend(forms.into_values().map(|reads| Half { hash, stage: Stage::Mesh, of, reads }));
    }
    for hash in behind {
        let of = &pixels[&hash];
        out.extend([Stage::Pixel, Stage::Quad].map(|stage| Half { hash, stage, of, reads: &of.reads }));
    }
    out
}

/// The pixel programs of `containers` that may stand behind a mesh program: those that take the very values one hands on, as in [`pairs`].
/// That finds every one of the 35,580 pairs in a list of the game's pipelines, and leaves out the interface's programs, which stand in many. One
/// that cannot be read counts as such.
fn behind_meshes(containers: &[(u64, &[u8])], threads: usize) -> std::io::Result<HashSet<u64>> {
    let (handed_on, takes) = (Mutex::new(BTreeSet::new()), Mutex::new(Vec::new()));
    let look = |n: usize| {
        let (hash, container) = containers[n];
        let values = |outputs| guarded(|| handed::declared(container, outputs).map_err(|e| e.to_string())).ok();
        match guarded(|| native(container)).map(|native| native.stage) {
            Ok(HwStage::Ms) => handed_on.lock().unwrap_or_else(|e| e.into_inner()).extend(values(true)),
            Ok(HwStage::Ps) => takes.lock().unwrap_or_else(|e| e.into_inner()).push((hash, values(false))),
            _ => {}
        }
    };
    each(containers.len(), threads, &look, &|_| ())?;
    let handed_on = handed_on.into_inner().unwrap_or_else(|e| e.into_inner());
    let takes = takes.into_inner().unwrap_or_else(|e| e.into_inner());
    Ok(takes.into_iter().filter(|(_, values)| values.as_ref().is_none_or(|v| handed_on.contains(v))).map(|(hash, _)| hash).collect())
}

/// Where a program lies in the pack.
#[derive(Clone, Copy)]
struct Entry {
    code: u32,
    at: u64,
    bindings: u32,
    /// The first bytes of a digest of both: whether what a stopped start left is what it wrote.
    mark: [u8; 24],
}

impl Entry {
    fn bytes(&self, (hash, stage, form): (u64, Stage, u8)) -> [u8; ENTRY as usize] {
        let mut out = [0; ENTRY as usize];
        out[..8].copy_from_slice(&hash.to_le_bytes());
        (out[8], out[9]) = (stage as u8, form);
        out[12..16].copy_from_slice(&self.code.to_le_bytes());
        out[16..24].copy_from_slice(&self.at.to_le_bytes());
        out[24..48].copy_from_slice(&self.mark);
        out[48..52].copy_from_slice(&self.bindings.to_le_bytes());
        out
    }

    fn read(row: &[u8; ENTRY as usize]) -> Option<((u64, Stage, u8), Self)> {
        let word = |at: usize| u32::from_le_bytes(*row[at..].first_chunk().expect("inside a row"));
        let long = |at: usize| u64::from_le_bytes(*row[at..].first_chunk().expect("inside a row"));
        let stage = [Stage::Quad, Stage::Vertex, Stage::Pixel, Stage::Compute, Stage::Mesh].into_iter().find(|&s| s as u8 == row[8])?;
        Some(((long(0), stage, row[9]), Self { code: word(12), at: long(16), bindings: word(48), mark: *row[24..].first_chunk().expect("inside a row") }))
    }
}

fn mark(bindings: &[u8], code: &[u8]) -> [u8; 24] {
    let mut digest = blake3::Hasher::new();
    digest.update(bindings).update(code);
    *digest.finalize().as_bytes().first_chunk().expect("thirty-two are more")
}

/// The pack as it grows: the programs behind a list that is written last, and beside it the rows of that list as they come (`journal`), so that
/// another start goes on behind the last program that is whole.
struct Pack {
    path: PathBuf,
    file: File,
    journal: File,
    at: u64,
    list: BTreeMap<(u64, Stage, u8), Entry>,
}

impl Pack {
    fn open(work: &Path, card: Card) -> std::io::Result<Self> {
        let open = |path: &Path| File::options().read(true).write(true).create(true).truncate(false).open(path);
        let path = work.join(format!("programs-{card}"));
        let (mut file, mut journal) = (open(&path)?, open(&work.join(format!("list-{card}")))?);
        let mut rows = Vec::new();
        journal.read_to_end(&mut rows)?;
        let len = file.metadata()?.len();
        let (mut at, mut whole, mut list) = (HEAD + ENTRY * ROOM, 0, BTreeMap::new());
        file.seek(SeekFrom::Start(at.min(len)))?;
        let mut bytes = Vec::new();
        for row in rows.as_chunks::<{ ENTRY as usize }>().0 {
            let Some((key, entry)) = Entry::read(row) else { break };
            let size = u64::from(entry.bindings) + u64::from(entry.code);
            if entry.at != at || at + size > len {
                break;
            }
            bytes.resize(size as usize, 0);
            file.read_exact(&mut bytes)?;
            let (bindings, code) = bytes.split_at(entry.bindings as usize);
            if mark(bindings, code) != entry.mark {
                break;
            }
            (at, whole) = (at + size, whole + ENTRY);
            // (Pairs are made again: they are numbered in one go. So are the few plain forms.)
            if key.2 == USUAL {
                list.insert(key, entry);
            }
        }
        file.set_len(at)?;
        journal.set_len(whole)?;
        file.seek(SeekFrom::Start(at))?;
        journal.seek(SeekFrom::Start(whole))?;
        Ok(Self { path, file, journal, at, list })
    }

    /// What was made of program `hash` before, if all of it was.
    fn kept(&mut self, hash: u64) -> std::io::Result<Option<Vec<Made>>> {
        let Some(there) = whole_of(|stage| self.list.get(&(hash, stage, USUAL)).copied()) else { return Ok(None) };
        let mut out = Vec::new();
        for (stage, entry) in there {
            let mut bindings = vec![0; entry.bindings as usize];
            let mut code = vec![0; entry.code as usize];
            self.file.seek(SeekFrom::Start(entry.at))?;
            self.file.read_exact(&mut bindings)?;
            self.file.read_exact(&mut code)?;
            let ours = stage != Stage::Quad && ours::has(hash);
            out.push(Made { hash, stage, bindings, code, ours, form: USUAL });
        }
        self.file.seek(SeekFrom::Start(self.at))?;
        Ok(Some(out))
    }

    fn put(&mut self, hash: u64, m: &Made) -> std::io::Result<()> {
        if self.list.len() as u64 == ROOM {
            return Err(std::io::Error::other("more programs than its list has room for"));
        }
        let entry = Entry { code: m.code.len() as u32, at: self.at, bindings: m.bindings.len() as u32, mark: mark(&m.bindings, &m.code) };
        let key = (hash, m.stage, m.form);
        self.file.write_all(&m.bindings)?;
        self.file.write_all(&m.code)?;
        self.journal.write_all(&entry.bytes(key))?;
        self.list.insert(key, entry);
        self.at += (m.bindings.len() + m.code.len()) as u64;
        Ok(())
    }

    /// Writes the list and gives the file the name `out`.
    fn finish(mut self, out: &Path) -> std::io::Result<()> {
        let mut head = TAG.to_vec();
        head.extend((self.list.len() as u32).to_le_bytes());
        head.extend([0; 4]);
        self.list.iter().for_each(|(&key, entry)| head.extend(entry.bytes(key)));
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(&head)?;
        self.file.sync_all()?;
        drop(self.file);
        std::fs::rename(&self.path, out)
    }
}

/// The programs of `there` that make up a whole one: its only stage, or a pixel program's two forms.
fn whole_of(of: impl Fn(Stage) -> Option<Entry>) -> Option<Vec<(Stage, Entry)>> {
    let of = |stage| of(stage).map(|e| (stage, e));
    let alone = [Stage::Vertex, Stage::Compute, Stage::Mesh].into_iter().find_map(of);
    match (alone, of(Stage::Pixel), of(Stage::Quad)) {
        (Some(one), ..) => Some(vec![one]),
        (None, Some(pixel), Some(quad)) => Some(vec![pixel, quad]),
        _ => None,
    }
}

/// The pack of the version before, made for the same game and card: what comes out of the converter as it stands there is taken from it.
struct Before {
    file: Mutex<File>,
    list: HashMap<(u64, Stage), Entry>,
}

impl Before {
    fn open(path: &Path) -> std::io::Result<Self> {
        let mut file = File::open(path)?;
        let len = file.metadata()?.len();
        let mut head = [0; HEAD as usize];
        file.read_exact(&mut head)?;
        let count = u64::from(u32::from_le_bytes(*head[8..].first_chunk().expect("inside the head")));
        if head[..8] != *TAG || count > ROOM {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        let mut rows = vec![0; (count * ENTRY) as usize];
        file.read_exact(&mut rows)?;
        let rows = rows.as_chunks::<{ ENTRY as usize }>().0.iter().filter_map(Entry::read);
        let fits = |e: &Entry| e.at.checked_add(u64::from(e.bindings) + u64::from(e.code)).is_some_and(|end| end <= len);
        let list = rows.filter(|(key, e)| key.2 == USUAL && fits(e)).map(|((hash, stage, _), e)| ((hash, stage), e)).collect();
        Ok(Self { file: Mutex::new(file), list })
    }

    /// Program `hash` as it stands there, if it is whole and would come out the same.
    fn has(&self, hash: u64) -> Option<Vec<Made>> {
        // (Ours are only copied: always as this version has them.)
        let there = whole_of(|stage| self.list.get(&(hash, stage)).copied()).filter(|_| !ours::has(hash) && !anew(hash))?;
        there.into_iter().map(|(stage, entry)| self.one(hash, stage, entry)).collect()
    }

    fn one(&self, hash: u64, stage: Stage, entry: Entry) -> Option<Made> {
        let mut bindings = vec![0; entry.bindings as usize + entry.code as usize];
        {
            let mut file = self.file.lock().unwrap_or_else(|e| e.into_inner());
            file.seek(SeekFrom::Start(entry.at)).and_then(|_| file.read_exact(&mut bindings)).ok()?;
        }
        let code = bindings.split_off(entry.bindings as usize);
        (mark(&bindings, &code) == entry.mark).then_some(Made { hash, stage, bindings, code, ours: false, form: USUAL })
    }
}

/// What the threads share.
struct State<'c> {
    pack: Pack,
    went: Went,
    failed: Option<std::io::Error>,
    /// How many joined forms each mesh program has so far.
    forms: HashMap<u64, u32>,
    /// The pixel programs, and the mesh programs that hand on too much: for the pairs.
    pixels: BTreeMap<u64, Whole<'c>>,
    large: BTreeMap<u64, Whole<'c>>,
}

/// Asked for every program before it goes in; what it refuses is missing.
pub type Check<'a> = &'a (dyn Fn(&Made) -> Result<(), String> + Sync);

impl State<'_> {
    fn add(&mut self, made: Result<Made, Missing>, is_kept: bool) {
        let m = match made {
            Ok(_) if self.failed.is_some() => return,
            Ok(m) => m,
            Err(missing) => return self.went.missing.push(missing),
        };
        let mut key = m.hash;
        if m.form == JOINED && m.stage == Stage::Mesh {
            // (Without a gap, whichever could not be made: so the renderer looks for them.)
            let n = self.forms.entry(m.hash).or_default();
            key = numbered(m.hash, *n);
            *n += 1;
        }
        if !is_kept && let Err(e) = self.pack.put(key, &m) {
            self.failed = Some(e);
            return;
        }
        self.went.made[m.stage as usize] += usize::from(m.form == USUAL);
        self.went.joined += usize::from(m.form == JOINED);
        self.went.plain += usize::from(m.form == PLAIN);
        self.went.by_depth += usize::from(m.form == BY_DEPTH);
        self.went.ours += usize::from(m.ours);
        self.went.kept += usize::from(is_kept);
    }
}

fn checked(made: Result<Made, Missing>, check: Check<'_>) -> Result<Made, Missing> {
    made.and_then(|m| match check(&m) {
        Ok(()) => Ok(m),
        Err(why) => Err(Missing { hash: m.hash, stage: Some(m.stage), why }),
    })
}

/// Runs `one` for every number below `count` on `threads` threads with room for the converter, and tells this thread's `tell` how many are done.
fn each(count: usize, threads: usize, one: &(dyn Fn(usize) + Sync), tell: &dyn Fn(usize)) -> std::io::Result<()> {
    let (next, done) = (AtomicUsize::new(0), AtomicUsize::new(0));
    std::thread::scope(|s| {
        let work = || {
            loop {
                let n = next.fetch_add(1, Relaxed);
                if n >= count {
                    break;
                }
                one(n);
                done.fetch_add(1, Relaxed);
            }
        };
        let mut all = Vec::new();
        for _ in 0..threads.clamp(1, count.max(1)) {
            match std::thread::Builder::new().name("make-pack".into()).stack_size(STACK).spawn_scoped(s, work) {
                Ok(thread) => all.push(thread),
                // (Those there are do it.)
                Err(e) if all.is_empty() => return Err(e),
                Err(_) => break,
            }
        }
        while all.iter().any(|t| !t.is_finished()) {
            std::thread::sleep(Duration::from_millis(50));
            tell(done.load(Relaxed));
        }
        Ok(())
    })
}

/// Makes the pack at `out` from `containers`, each with its [`hash`], on `threads` threads. What it has made stays in the folder `work` (on the
/// same disk as `out`), where another start goes on from it. `tell` hears how much of how much is done, from this thread. The file is
/// there whole or not at all; an error is one of the disk, never of a program.
///
/// `before`: the pack the version before made of the same game for the same card. The programs that have not changed since ([`anew`]) come
/// from it; where it cannot be read, all are made.
pub fn make<C: AsRef<[u8]> + Sync>(
    containers: &[(u64, C)],
    card: Card,
    before: Option<&Path>,
    work: &Path,
    out: &Path,
    threads: usize,
    check: Check<'_>,
    tell: &dyn Fn(u64, u64),
) -> Result<Went, String> {
    let before = before.and_then(|path| Before::open(path).ok());
    // (The others' programs do not depend on it.)
    let behind = if card.nvidia || card.rdna3 {
        let containers: Vec<(u64, &[u8])> = containers.iter().map(|c| (c.0, c.1.as_ref())).collect();
        behind_meshes(&containers, threads).map_err(|e| format!("{}: {e}", out.display()))?
    } else {
        HashSet::new()
    };
    // (What is asked here goes by the card, too.)
    set_card(card);
    let others = if before.is_some() && card.nvidia {
        let containers: Vec<(u64, &[u8])> = containers.iter().map(|c| (c.0, c.1.as_ref())).collect();
        those_of(&containers, threads, &|container| emit::layer_gradients() && emit::layer_gradients_may_change(container)).map_err(|e| format!("{}: {e}", out.display()))?
    } else if before.is_some() && card.amd {
        let containers: Vec<(u64, &[u8])> = containers.iter().map(|c| (c.0, c.1.as_ref())).collect();
        those_of(&containers, threads, &emit::radeon_made_anew).map_err(|e| format!("{}: {e}", out.display()))?
    } else {
        HashSet::new()
    };
    let taken = |hash| before.as_ref().filter(|_| !others.contains(&hash)).and_then(|before| before.has(hash))
        // (It may be the usual one of the card's maker: then what this card refuses is in it, and made anew, and all others are the same for both.)
        .filter(|made| !made.iter().any(|m| card.refuses(&m.code)));
    let refused = refused_by(card);
    let depths = |hash| card.rdna3 && behind.contains(&hash);
    make_of(containers, card, &taken, refused, &depths, work, out, threads, check, tell, &|hash, container| program(hash, container, card.nvidia && behind.contains(&hash)))
}

/// [`make`] of programs that did not come with the game's own: what a pixel program of these stands behind cannot be told from them alone (a mod
/// that changes how something looks brings that program and leaves the mesh program in front of it), so each is made as for behind a mesh program.
pub fn make_others<C: AsRef<[u8]> + Sync>(
    containers: &[(u64, C)],
    card: Card,
    work: &Path,
    out: &Path,
    threads: usize,
    check: Check<'_>,
    tell: &dyn Fn(u64, u64),
) -> Result<Went, String> {
    let refused = refused_by(card);
    let pixel = |container: &[u8]| guarded(|| native(container)).is_ok_and(|native| native.stage == HwStage::Ps);
    make_of(containers, card, &|_| None, refused, &|_| card.rdna3, work, out, threads, check, tell, &|hash, container| {
        program(hash, container, card.nvidia && pixel(container))
    })
}

/// Those of `containers` that `changed` says come out otherwise on this card than in the pack of a version before. Which ones do only their translation
/// says ([`emit::layer_gradients`] on NVIDIA's cards, [`emit::radeon_made_anew`] on AMD's), so all that may are made again; the others among them come
/// out as they were.
fn those_of(containers: &[(u64, &[u8])], threads: usize, changed: &(dyn Fn(&[u8]) -> bool + Sync)) -> std::io::Result<HashSet<u64>> {
    let found = Mutex::new(HashSet::new());
    let look = |n: usize| {
        let (hash, container) = containers[n];
        if guarded(|| Ok::<_, String>(changed(container))).unwrap_or(true) {
            found.lock().unwrap_or_else(|e| e.into_inner()).insert(hash);
        }
    };
    each(containers.len(), threads, &look, &|_| ())?;
    Ok(found.into_inner().unwrap_or_else(|e| e.into_inner()))
}

/// Adds what `one` makes of every number below `count`, as [`each`] runs it, in the order of the numbers and not of the threads: a mesh program's
/// joined forms are numbered as they are added, and what has a number is to be the same in every pack of the same game.
fn add_in_order(state: &Mutex<State<'_>>, count: usize, threads: usize, one: &(dyn Fn(usize) -> Result<Made, Missing> + Sync), tell: &dyn Fn(usize)) -> std::io::Result<()> {
    let made: Vec<_> = (0..count).map(|_| Mutex::new(None)).collect();
    let keep = |n: usize| *made[n].lock().unwrap_or_else(|e| e.into_inner()) = Some(one(n));
    each(count, threads, &keep, tell)?;
    let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
    made.into_iter().filter_map(|m| m.into_inner().unwrap_or_else(|e| e.into_inner())).for_each(|m| state.add(m, false));
    Ok(())
}

/// [`make`] of the raw forms ([`raw_program`]), each under the program's own hash: a pack to stand beside the other.
pub fn make_raw<C: AsRef<[u8]> + Sync>(
    containers: &[(u64, C)],
    card: Card,
    work: &Path,
    out: &Path,
    threads: usize,
    check: Check<'_>,
    tell: &dyn Fn(u64, u64),
) -> Result<Went, String> {
    make_of(containers, card, &|_| None, &[], &|_| false, work, out, threads, check, tell, &raw_program)
}

#[allow(clippy::too_many_arguments)]
fn make_of<C: AsRef<[u8]> + Sync>(
    containers: &[(u64, C)],
    card: Card,
    taken: &(dyn Fn(u64) -> Option<Vec<Made>> + Sync),
    refused: &[u64],
    depths: &(dyn Fn(u64) -> bool + Sync),
    work: &Path,
    out: &Path,
    threads: usize,
    check: Check<'_>,
    tell: &dyn Fn(u64, u64),
    of_container: &(dyn Fn(u64, &[u8]) -> Vec<Result<Made, Missing>> + Sync),
) -> Result<Went, String> {
    set_card(card);
    let of = |e: std::io::Error| format!("{}: {e}", out.display());
    let mut seen = HashSet::new();
    let containers: Vec<(u64, &[u8])> = containers.iter().map(|c| (c.0, c.1.as_ref())).filter(|c| seen.insert(c.0)).collect();
    // (The pairs, which take as long as a few hundred programs.)
    let total = (containers.len() + containers.len() / 50) as u64;
    let pack = Pack::open(work, card).map_err(of)?;
    let state = Mutex::new(State { pack, went: Went::default(), failed: None, forms: HashMap::new(), pixels: BTreeMap::new(), large: BTreeMap::new() });
    let hold = || state.lock().unwrap_or_else(|e| e.into_inner());

    let program = |n: usize| {
        let (hash, container) = containers[n];
        let kept = {
            let mut state = hold();
            if state.failed.is_some() {
                return;
            }
            state.pack.kept(hash).unwrap_or_else(|e| {
                state.failed = Some(e);
                None
            })
        };
        let is_kept = kept.is_some();
        let taken = if is_kept { None } else { taken(hash) };
        let taken_of_it = taken.as_ref().map_or(0, Vec::len);
        let made = kept.or(taken).map_or_else(|| of_container(hash, container).into_iter().map(|m| checked(m, check)).collect(), |there| there.into_iter().map(Ok).collect::<Vec<_>>());
        // (Ours are the whole program and stand in no pair that needs this.)
        let good = || made.iter().filter_map(|m| m.as_ref().ok());
        let plain = good().next().filter(|m| !m.ours && refused.contains(&hash)).map(|m| checked(plain(hash, container, m), check));
        let first = good().next().filter(|m| !m.ours);
        let pixel = first.filter(|m| m.stage == Stage::Pixel);
        let depths: Vec<_> = if pixel.is_some() && depths(hash) {
            by_depth(hash, container, &good().collect::<Vec<_>>()).into_iter().map(|m| checked(m, check)).collect()
        } else {
            Vec::new()
        };
        let large = first.is_some_and(|m| m.stage == Stage::Mesh) && too_much(container).unwrap_or(false);
        let whole = (large || pixel.is_some()).then(|| {
            let declares = guarded(|| handed::declared(container, large).map_err(|e| e.to_string()))?;
            let reads = pixel.map_or(Ok(Vec::new()), |m| handed::read(&m.code).map_err(|e| e.to_string()))?;
            Ok::<_, String>(Whole { container, binds: good().map(|m| (m.stage, m.bindings.clone())).collect(), declares, reads })
        });
        let mut state = hold();
        match whole {
            Some(Ok(whole)) if large => drop(state.large.insert(hash, whole)),
            Some(Ok(whole)) => drop(state.pixels.insert(hash, whole)),
            _ => {}
        }
        state.went.taken += taken_of_it;
        made.into_iter().for_each(|m| state.add(m, is_kept));
        plain.into_iter().chain(depths).for_each(|m| state.add(m, false));
    };
    let mut all = each(containers.len(), threads, &program, &|done| tell(done as u64, total));

    if all.is_ok() {
        let (pixels, large) = {
            let mut state = hold();
            (std::mem::take(&mut state.pixels), std::mem::take(&mut state.large))
        };
        let mut missing = Vec::new();
        let halves = pairs(&large, &pixels, &mut missing);
        hold().went.missing.extend(missing);
        let half = |n: usize| checked(halves[n].made(), check);
        let from = containers.len() as u64;
        all = add_in_order(&state, halves.len(), threads, &half, &|done| tell(from + (total - from) * done as u64 / halves.len().max(1) as u64, total));
    }

    let State { pack, mut went, failed, .. } = state.into_inner().unwrap_or_else(|e| e.into_inner());
    all.and(failed.map_or(Ok(()), Err)).and_then(|()| pack.finish(out)).map_err(of)?;
    tell(total, total);
    went.missing.sort_by_key(|m| (m.hash, m.stage));
    Ok(went)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CARD: Card = Card { nvidia: true, amd: false, rdna2: false, rdna3: false, lanes: 32, rays: true, barycentrics: true };
    const AMDS: Card = Card { nvidia: false, amd: true, lanes: 64, ..CARD };

    #[test]
    fn a_kind_of_card_is_one_word() {
        let all = [CARD, AMDS, Card { rdna2: true, ..AMDS }, Card { rdna3: true, ..AMDS }, Card { nvidia: false, lanes: 16, ..CARD }];
        for card in all.into_iter().chain(all.map(|card| Card { rays: false, ..card })) {
            for card in [card, Card { barycentrics: false, ..card }] {
                assert_eq!(card.to_string().parse(), Ok(card));
            }
        }
        // (The name of the files that are there already.)
        assert_eq!((CARD.to_string(), Card { rays: false, ..CARD }.to_string()), ("nvidia-32".into(), "nvidia-32-without-rays".into()));
        assert_eq!("".parse::<Card>(), Err(()));
        for no in ["matrox-32", "amd-64", "nvidia-32-rdna2", "amd-64-later-rdna2", "amd-64-rdna3-rdna2"] {
            assert_eq!(no.parse::<Card>(), Err(()), "{no}");
        }
        assert_eq!(Card { rdna2: true, rays: false, ..AMDS }.to_string(), "amd-64-rdna2-without-rays");
        assert_eq!(Card { rdna3: true, ..AMDS }.to_string(), "amd-64-rdna3");
    }

    #[test]
    fn the_cards_of_the_older_kind_are_known() {
        // (RX 6750 XT, 6600, 6650 XT, 6500; then RX 7900 XTX, 7600M XT, 9070 XT, 9060 XT.)
        assert_eq!([0x73df, 0x73ff, 0x73ef, 0x743f, 0x744c, 0x73f0, 0x7550, 0x7590].map(is_rdna2), [true, true, true, true, false, false, false, false]);
        assert_eq!([0x73df, 0x744c, 0x747e, 0x7480, 0x73f0, 0x7550, 0x7590].map(is_rdna3), [false, true, true, true, true, false, false]);
    }

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let at = std::env::temp_dir().join(format!("clancy-native-pack-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&at);
            std::fs::create_dir_all(&at).unwrap();
            Self(at)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn one(hash: u64, stage: Stage, code: &[u8]) -> Made {
        Made { hash, stage, bindings: vec![7; 5], code: code.to_vec(), ours: false, form: USUAL }
    }

    #[test]
    fn what_is_no_program_is_missing_and_the_pack_is_still_made() {
        let at = Folder::new("missing");
        let out = at.0.join("render.pack");
        let told = std::cell::Cell::new((0, 0));
        let containers = [(1, b"no container"), (2, b"no container"), (1, b"no container")];
        let went = make(&containers, CARD, None, &at.0, &out, 2, &|_| Ok(()), &|done, total| told.set((done, total))).unwrap();
        assert_eq!(went.missing.iter().map(|m| m.hash).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(told.get(), (2, 2));
        let pack = std::fs::read(&out).unwrap();
        assert_eq!((&pack[..8], &pack[8..16]), (&TAG[..], &[0; 8][..]));
    }

    #[test]
    fn a_stopped_pack_goes_on_behind_the_last_whole_program() {
        let at = Folder::new("stopped");
        let mut pack = Pack::open(&at.0, CARD).unwrap();
        for m in [one(3, Stage::Compute, b"three"), one(4, Stage::Pixel, b"four"), one(4, Stage::Quad, b"four, masked"), one(5, Stage::Pixel, b"five"), one(6, Stage::Mesh, b"six")] {
            pack.put(m.hash, &m).unwrap();
        }
        pack.put(99, &Made { form: JOINED, ..one(6, Stage::Mesh, b"a pair") }).unwrap();
        let (path, end) = (pack.path.clone(), pack.at);
        drop(pack);
        // Half a row more, as a stop in the middle leaves it; and nothing of it is lost.
        std::fs::File::options().append(true).open(at.0.join("list-nvidia-32")).unwrap().write_all(&[1; 20]).unwrap();
        let mut pack = Pack::open(&at.0, CARD).unwrap();
        assert_eq!((pack.at, pack.list.len()), (end, 5));
        assert_eq!(pack.kept(3).unwrap().unwrap()[0].code, b"three");
        assert_eq!(pack.kept(4).unwrap().unwrap().iter().map(|m| m.stage).collect::<Vec<_>>(), [Stage::Pixel, Stage::Quad]);
        // One form of two, and none.
        assert!(pack.kept(5).unwrap().is_none() && pack.kept(7).unwrap().is_none());
        drop(pack);
        // The last bytes did not reach the disk: what lies before them stays.
        std::fs::File::options().write(true).open(&path).unwrap().set_len(end - 8).unwrap();
        assert_eq!(Pack::open(&at.0, CARD).unwrap().list.len(), 5);
        // The second program is damaged: the first stays.
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[(HEAD + ENTRY * ROOM) as usize + 12] ^= 1;
        std::fs::write(&path, bytes).unwrap();
        assert_eq!(Pack::open(&at.0, CARD).unwrap().list.len(), 1);
        // Another kind of card begins anew.
        assert!(Pack::open(&at.0, AMDS).unwrap().list.is_empty());
    }

    /// Three joined forms of one mesh program, on threads that are done in one order and in the other.
    #[test]
    fn joined_forms_have_the_same_numbers_whichever_is_made_first() {
        let packed = |name: &str, last: usize| {
            let at = Folder::new(name);
            let pack = Pack::open(&at.0, CARD).unwrap();
            let state = Mutex::new(State { pack, went: Went::default(), failed: None, forms: HashMap::new(), pixels: BTreeMap::new(), large: BTreeMap::new() });
            let all = [&b"first"[..], b"second", b"third"];
            let form = |n: usize| {
                std::thread::sleep(Duration::from_millis(20 * n.abs_diff(last) as u64));
                Ok(Made { form: JOINED, ..one(6, Stage::Mesh, all[n]) })
            };
            add_in_order(&state, all.len(), all.len(), &form, &|_| ()).unwrap();
            let state = state.into_inner().unwrap();
            for (n, code) in all.iter().enumerate() {
                let entry = state.pack.list[&(numbered(6, n as u32), Stage::Mesh, JOINED)];
                assert_eq!(entry.mark, mark(&[7; 5], code), "form {n}, {name}");
            }
            let out = at.0.join("render.pack");
            state.pack.finish(&out).unwrap();
            std::fs::read(&out).unwrap()
        };
        assert!(packed("forward", 0) == packed("backward", 2));
    }

    #[test]
    fn the_list_is_sorted_and_names_every_program() {
        let at = Folder::new("list");
        let mut pack = Pack::open(&at.0, CARD).unwrap();
        for m in [one(9, Stage::Mesh, b"nine"), one(2, Stage::Pixel, b"two"), one(2, Stage::Quad, b"two, masked")] {
            pack.put(m.hash, &m).unwrap();
        }
        let out = at.0.join("render.pack");
        pack.finish(&out).unwrap();
        let bytes = std::fs::read(&out).unwrap();
        let rows = bytes[HEAD as usize..].as_chunks::<{ ENTRY as usize }>().0[..3].iter().map(|r| Entry::read(r).unwrap()).collect::<Vec<_>>();
        assert_eq!(rows.iter().map(|r| (r.0.0, r.0.1)).collect::<Vec<_>>(), [(2, Stage::Quad), (2, Stage::Pixel), (9, Stage::Mesh)]);
        let of = |e: &Entry| bytes[(e.at + u64::from(e.bindings)) as usize..][..e.code as usize].to_vec();
        assert_eq!(rows.iter().map(|r| of(&r.1)).collect::<Vec<_>>(), [&b"two, masked"[..], b"two", b"nine"]);
    }

    /// What a program binds that has two words of user data, a sampler of each kind and `b1`, and `b128` where `rooted`.
    fn binds(rooted: bool) -> Vec<u8> {
        use clancy_native_shader::RootType;
        use clancy_native_shader::emit::{StaticSampler, UserData};
        let native = NativeProgram {
            stage: HwStage::Cs,
            wave64: false,
            vgprs: 1,
            layout: Vec::new(),
            used: Vec::new(),
            io: clancy_native_shader::native::StageIo::Cs(clancy_native_shader::native::ComputeIo { rsrc2: 0, threads: [1; 3] }),
            code: Vec::new(),
        };
        let word = |index| UserData { index, slot: 0, root: RootType::Constants, dword: index };
        let host = HostShader {
            stage: native.stage,
            dxil: Vec::new(),
            user_data: vec![word(0), word(1)],
            samplers: vec![[1, 2, 3, 4]],
            static_samplers: vec![StaticSampler { filter: 0, address: [1; 3], mip_lod_bias: 0.0, max_anisotropy: 1, comparison: 0, border: 0, min_lod: 0.0, max_lod: 1.0 }],
            root_cbvs: vec![1],
            root_srvs: vec![2],
            root_uavs: Vec::new(),
            root_indexed_views: Vec::new(),
            half_views: Vec::new(),
            half_accesses: 0,
            lds_meetings: [0; 2],
            constant_reads: Vec::new(),
            slot_views: Vec::new(),
            rooted: if rooted { vec![(1, 0)] } else { Vec::new() },
            tables: Default::default(),
        };
        bindings::written(&host, &native, &[]).unwrap()
    }

    #[test]
    fn what_comes_out_the_same_is_taken_from_the_pack_before() {
        let at = Folder::new("before");
        let (work, old) = (at.0.join("work"), at.0.join("old.pack"));
        std::fs::create_dir_all(&work).unwrap();
        let mut pack = Pack::open(&work, CARD).unwrap();
        let bound = |hash, stage, rooted, code: &[u8]| Made { bindings: binds(rooted), ..one(hash, stage, code) };
        let all = [
            bound(1, Stage::Compute, true, b"computes"),
            bound(2, Stage::Pixel, true, b"rooted"),
            bound(2, Stage::Quad, true, b"rooted, masked"),
            bound(3, Stage::Pixel, false, b"not rooted"),
            bound(3, Stage::Quad, false, b"not rooted, masked"),
            bound(4, Stage::Pixel, false, b"without its other form"),
            bound(5, Stage::Mesh, false, b"mesh"),
            bound(6, Stage::Vertex, false, b"damaged"),
            Made { bindings: b"another form".to_vec(), ..one(7, Stage::Mesh, b"unreadable") },
            bound(0x002e_93a6_cc2a_a355, Stage::Compute, false, b"ours, as it was"),
            bound(COUNTS[1], Stage::Compute, false, b"counting raw"),
            bound(0x1171_43a2_78e9_a631, Stage::Compute, false, b"as the version before made it already"),
        ];
        all.iter().for_each(|m| pack.put(m.hash, m).unwrap());
        pack.finish(&old).unwrap();
        let mut bytes = std::fs::read(&old).unwrap();
        let damaged = bytes.windows(7).position(|w| w == b"damaged").unwrap();
        bytes[damaged] ^= 1;
        std::fs::write(&old, bytes).unwrap();
        let before = Before::open(&old).unwrap();
        let taken = [1, 2, 3, 4, 5, 6, 7, 0x002e_93a6_cc2a_a355, COUNTS[1], 0x1171_43a2_78e9_a631].map(|hash| before.has(hash).map_or(0, |made| made.len()));
        assert_eq!(taken, [1, 2, 2, 0, 1, 0, 1, 0, 0, 1]);
        // Into the new pack, as they stood there; what is not there is made (here: of no container).
        let (next, out) = (at.0.join("next"), at.0.join("new.pack"));
        std::fs::create_dir_all(&next).unwrap();
        let containers = [1, 3, 4, 5].map(|hash| (hash, b"no container"));
        let went = make(&containers, CARD, Some(&old), &next, &out, 2, &|_| Ok(()), &|_, _| ()).unwrap();
        assert_eq!((went.taken, went.missing.iter().map(|m| m.hash).collect::<Vec<_>>()), (4, vec![4]));
        let new = Before::open(&out).unwrap();
        assert_eq!(new.has(3).unwrap().into_iter().map(|m| m.code).collect::<Vec<_>>(), [&b"not rooted"[..], b"not rooted, masked"]);
        // No pack at all, or something else: everything is made.
        std::fs::write(&old, b"something else").unwrap();
        assert!(Before::open(&old).is_err() && Before::open(&at.0.join("none")).is_err());
    }

    #[test]
    fn a_program_without_a_raw_form_gets_none() {
        assert!(raw_program(1, b"no container").iter().all(|m| m.as_ref().is_err_and(|m| m.why == "it has no raw form")));
        // The four that are translated, and the one of ours, with other code in each of its forms.
        let all = [0xfd83_93c7_f4e0_e3da, 0x0494_59e0_c78e_0d50, 0x1127_6d0c_8bbe_180a, 0x03e3_e267_83a5_799b, 0xf0c9_1b4d_2578_f5bf];
        assert!(all.into_iter().all(has_raw) && !has_raw(1));
        assert!(ours::raw_differs(all[4]));
        let light = [
            0x1171_43a2_78e9_a631, 0x1990_de5f_0da4_0d2e, 0x20b2_9129_b7ef_19a1, 0x280c_a1bc_1c66_1b09, 0x2dc3_64df_5d32_78b8,
            0x39f0_e9ae_b156_a61c, 0x4ffb_e3ba_14ce_55f2, 0x50d8_d611_c254_e5ed, 0x6a6b_a6d6_4dfa_b671, 0x6edb_bef1_8c70_bf09,
            0x6f21_79fb_967a_d15a, 0x6f62_5801_5564_a908, 0x743d_2704_6a43_14fb, 0x940c_2635_dc13_12f4, 0xb538_852f_58c9_9307,
            0xc940_b98b_5601_d7a8, 0xd0e2_a82c_01b3_fdf1, 0xd19c_3feb_e49c_9d35, 0xdcfe_cfae_48dc_eed5, 0xfbfc_d5cf_080a_1ed0,
            0xfd6b_ee80_8eca_9976,
        ];
        assert!(light.into_iter().all(has_raw));
    }

    /// All of ours name structures that can be read, and say what they bind.
    #[test]
    fn our_own_programs_are_whole() {
        assert!(ours::all(), "one of ours cannot be read");
        let mut fog = FOG_TILES;
        fog.sort_unstable();
        assert_eq!(ours::alone(), fog, "those with their views at registers alone are the fog's");
    }

    /// A card without rays refuses a program that traces, whatever else that does: each of ours has a form whose rays all miss.
    #[test]
    fn each_of_ours_that_traces_has_a_form_that_does_not() {
        let (tracing, fit) = ours::tracing();
        assert!(tracing == 64 && fit, "{tracing} trace");
    }

    #[test]
    fn a_tabled_mismatch_falls_back_to_the_heap_form() {
        set_card(CARD);
        let own = ours::of(0xf0c9_1b4d_2578_f5bf, HwStage::Cs).expect("material masks replacement");
        assert!(own.has_registers());
        let empty = || HostShader {
            stage: HwStage::Cs,
            dxil: Vec::new(),
            user_data: Vec::new(),
            samplers: Vec::new(),
            static_samplers: Vec::new(),
            root_cbvs: Vec::new(),
            root_srvs: vec![emit::SLOT_TABLES, emit::SLOT_SHIFTS],
            root_uavs: Vec::new(),
            root_indexed_views: Vec::new(),
            half_views: Vec::new(),
            half_accesses: 0,
            lds_meetings: [0; 2],
            constant_reads: Vec::new(),
            slot_views: Vec::new(),
            rooted: Vec::new(),
            tables: Default::default(),
        };
        // The tabled translation lacks the expected `unordered` entries, so `put_into_registers` fails;
        // `put_own` must fall back to the heap-indexed form instead of dropping the shader.
        let (host, structures) = put_own(own, || Ok(empty()), || Ok(empty())).expect("falls back to heap-indexed form");
        assert!(structures.is_empty() && !host.dxil.is_empty());
    }
}
