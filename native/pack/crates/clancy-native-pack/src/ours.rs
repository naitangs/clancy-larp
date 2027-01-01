//! The programs we wrote ourselves (`shaders/replace` of Clancy), compiled when this was built. One binds what the translation of the game's
//! program binds, and the structures for rays its `.views` file names. For a program that does not translate, what it binds is made
//! from the game's own layout and an `.interface` file. (Clancy's `shader_replace.rs` has the same rules, its README the files.)
use std::collections::BTreeSet;
use std::io::Read;
use std::sync::LazyLock;

use clancy_native_shader::emit::sites::{RTAS_VIEWS, SLOT_RTAS};
use clancy_native_shader::emit::{
    self, EVERY_ENTRY, HostShader, ROOT_CBV_SPACE, ROOTED_CBV, SLOT_SHIFTS, SLOT_STRIDES, SLOT_TABLES, StaticSampler, USER_GROUP_BASE, USER_RAW_SHIFTS, UserData,
};
use clancy_native_shader::{Container, FourCC, HwStage, NativeProgram, ResourceType, RootType};

use crate::bindings::Structure;

include!(concat!(env!("OUT_DIR"), "/ours.rs"));

/// Ours, their code inflated at the first use and kept as long as the program runs.
static OURS: LazyLock<Vec<Ours>> = LazyLock::new(|| {
    let mut all = Vec::with_capacity(SIZE);
    let read = flate2::read::DeflateDecoder::new(&include_bytes!(concat!(env!("OUT_DIR"), "/ours.z"))[..]).read_to_end(&mut all);
    assert!(read.is_ok() && all.len() == SIZE, "our own programs in this file are damaged: {read:?}");
    ours(all.leak())
});

pub(crate) struct Ours {
    pub(crate) hash: u64,
    pub(crate) stage: &'static str,
    code: &'static [u8],
    views: Option<&'static str>,
    interface: Option<&'static str>,
    /// The form that takes its views from registers the root signature serves, and the list of those (`.tabled`).
    tabled: Option<&'static [u8]>,
    registers: Option<&'static str>,
    /// The code of its raw form, if it has one, as it is and with its views at registers (`build.rs`).
    raw: [Option<&'static [u8]>; 2],
    /// Of one that traces, the same with every ray a miss, for a card that refuses the other (`shaders/replace/no_rays.hlsli`).
    no_rays: Option<&'static [u8]>,
    /// Likewise with sound rays alone given to the card, for a Radeon (`shaders/replace/sound_rays.hlsli`, `emit::ray_sound`).
    sound: Option<&'static [u8]>,
    /// Of one that counts in the title's buffers of a format, `code` and `no_rays` with those counts through typed views, for an Intel card
    /// (`emit::typed_counts`).
    typed: [Option<&'static [u8]>; 2],
}

/// Programs of which the ready pack has the plain translation, its views in the root signature, where our replacement opens each view through
/// the heap: on NVIDIA's cards the pack takes the translation as well. (Those that trace rays: the translator puts
/// the queries in the place of the walks itself.) Not here: what the ready pack has by hand
/// too; the two programs of the shadow atlas, whose layout five more of ours share; and the water's two with guards against broken values.
const TRANSLATED: [u64; 23] = [
    0x07fb_4c72_3c42_41ed,
    0x0873_f80d_d84a_3c5c, // rays
    0x0908_c3a8_5098_c08c,
    0x1369_8681_2880_cead,
    0x1f1f_bd86_759b_3da2,
    0x2dc3_64df_5d32_78b8,
    0x32ed_072b_9f84_5048, // rays
    0x3592_426e_3e91_42d8, // rays
    0x36f0_4a4e_d0ad_1d9b, // rays
    0x7c14_19b5_888b_6d38,
    0x7c64_9c42_2f62_08e4,
    0x926c_46ba_b3b8_6bd6,
    0x940c_2635_dc13_12f4,
    0xa101_79ab_7eda_0dc3,
    0xb58e_b3ca_6ee4_6427, // rays
    0xb968_8048_2a17_f632,
    0xc3f6_5a5e_b6b8_cbb3,
    0xc418_3d3c_bee2_8e8e,
    0xd3c3_3084_7c59_7f3c,
    0xd723_97c7_9be4_bd1a,
    0xecbd_c68c_0c21_db6f,
    0xf22a_76fc_b967_ee59, // rays
    0xf607_780a_a8e5_02d0, // rays
];

fn name(stage: HwStage) -> &'static str {
    match stage {
        HwStage::Vs => "vertex",
        HwStage::Ps => "pixel",
        HwStage::Ms => "mesh",
        HwStage::Cs => "compute",
        _ => "",
    }
}

/// Ours for program `hash`, if there is one that this card's pack takes.
pub(crate) fn of(hash: u64, stage: HwStage) -> Option<&'static Ours> {
    OURS.iter().find(|o| o.hash == hash && o.stage == name(stage) && has(hash))
}

/// Those of [`TRANSLATED`] that trace rays. An AMD card takes the translation of these as well: cards of the RX 6000, RX 7000 and RX 9000
/// series alike were lost in passes that ran ours.
const RAY_WALKS: [u64; 7] = [
    0x0873_f80d_d84a_3c5c,
    0x32ed_072b_9f84_5048,
    0x3592_426e_3e91_42d8,
    0x36f0_4a4e_d0ad_1d9b,
    0xb58e_b3ca_6ee4_6427,
    0xf22a_76fc_b967_ee59,
    0xf607_780a_a8e5_02d0,
];

/// Whether one of ours stands for program `hash` in this card's pack. (One that is there with its views at registers alone was written for the registers
/// of NVIDIA's cards: [`Ours::alone`].)
pub(crate) fn has(hash: u64) -> bool {
    OURS.iter().any(|o| o.hash == hash && (!o.alone() || emit::fog_bursts())) && !(emit::lean() && TRANSLATED.contains(&hash)) && !(emit::host_amd() && RAY_WALKS.contains(&hash))
}

/// Whether a compiled program asks for a card that traces rays out of it.
#[cfg(test)]
pub(crate) fn traces(code: &[u8]) -> bool {
    /// `D3D_SHADER_REQUIRES_RAYTRACING_TIER_1_1`.
    const TIER_1_1: u64 = 0x10_0000;
    let wants = Container::parse(code).ok().and_then(|c| c.part(FourCC::SFI0)?.data.first_chunk().map(|b| u64::from_le_bytes(*b)));
    wants.is_some_and(|wants| wants & TIER_1_1 != 0)
}

/// Whether one of ours for program `hash` has a raw form.
pub(crate) fn has_raw(hash: u64) -> bool {
    OURS.iter().any(|o| o.hash == hash && o.raw[0].is_some())
}

/// The programs whose only form has its views at registers, in the order of their numbers.
#[cfg(test)]
pub(crate) fn alone() -> Vec<u64> {
    let mut all: Vec<u64> = OURS.iter().filter(|o| o.alone()).map(|o| o.hash).collect();
    all.sort_unstable();
    all
}

/// Whether both raw forms of ours for `hash` are there and other code than the usual ones.
#[cfg(test)]
pub(crate) fn raw_differs(hash: u64) -> bool {
    OURS.iter().filter(|o| o.hash == hash).any(|o| o.raw[0].is_some_and(|raw| raw != o.code) && o.raw[1].is_some() && o.raw[1] != o.tabled)
}

/// The lines of a file without what is said in them.
fn lines(text: &str) -> impl Iterator<Item = Vec<&str>> {
    text.lines().map(|l| l.split('#').next().unwrap_or_default().split_whitespace().collect::<Vec<_>>()).filter(|w| !w.is_empty())
}

fn number<T: std::str::FromStr>(word: &str) -> Result<T, String> {
    word.parse().map_err(|_| format!("`{word}` is no number"))
}

/// The buffers a compiled program declares in the space of root views (`PSV0`): kind (2 constants, 4 read, 7 written) and register.
fn declared(code: &[u8]) -> Result<Vec<(u32, u8)>, String> {
    let c = Container::parse(code).map_err(|e| e.to_string())?;
    let psv = c.part(FourCC::PSV0).ok_or("our code does not say what it binds")?.data;
    let word = |at: usize| psv.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().expect("four"))).ok_or("our code's list of what it binds is cut short");
    let at = 4 + word(0)? as usize;
    let (count, size) = (word(at)?, if word(at)? == 0 { 0 } else { word(at + 4)? as usize });
    let mut out = Vec::new();
    for n in 0..count as usize {
        let [kind, space, low, high] = [0, 4, 8, 12].map(|b| word(at + 8 + n * size + b));
        if space? == ROOT_CBV_SPACE {
            let (low, high) = (low?, high?);
            let kind = kind?;
            for r in low..=high.min(low + 255) {
                out.push((kind, u8::try_from(r).map_err(|_| format!("our code binds register {r}"))?));
            }
        }
    }
    Ok(out)
}

impl Ours {
    /// Whether it has the form with its views at registers alone.
    fn alone(&self) -> bool {
        self.registers.is_some_and(|text| lines(text).any(|line| line == ["alone"]))
    }

    /// The same with the code of its raw form; `None` where it has none.
    pub(crate) fn raw(&self) -> Option<Self> {
        let [code, tabled] = self.raw;
        Some(Self { code: code?, tabled: self.tabled.and(tabled), raw: [None; 2], ..*self })
    }

    /// Its code for this card.
    fn code(&self) -> &'static [u8] {
        let rays = emit::host_ray_queries();
        let [typed, typed_no_rays] = self.typed.map(|code| code.filter(|_| emit::typed_counts::on()));
        self.no_rays.filter(|_| !rays).map(|usual| typed_no_rays.unwrap_or(usual)).unwrap_or_else(|| typed.or(self.sound.filter(|_| emit::ray_sound())).unwrap_or(self.code))
    }

    /// The structures its code for this card traces: none where every ray is a miss.
    fn structures(&self) -> Result<Vec<Structure>, String> {
        let mut out = Vec::new();
        if self.no_rays.is_some() && !emit::host_ray_queries() {
            return Ok(out);
        }
        for line in lines(self.views.unwrap_or_default()) {
            let (words, places) = match &line[..] {
                ["heap"] => continue,
                [k, slot, dword] => ([k, slot, dword], false),
                [k, slot, dword, "positions"] => ([k, slot, dword], true),
                _ => return Err(format!("a line of structures: {line:?}")),
            };
            let (k, slot, dword) = (number::<u8>(words[0])?, number(words[1])?, number::<u32>(words[2])?);
            if k >= RTAS_VIEWS || dword % 8 != 0 {
                return Err(format!("a structure at {line:?}"));
            }
            out.push(Structure { k, slot, entry: dword / 8, places });
        }
        Ok(out)
    }

    /// `host`, the translation, with our code in the place of its own; and the structures the code traces.
    pub(crate) fn put_into(&self, mut host: HostShader) -> Result<(HostShader, Vec<Structure>), String> {
        let structures = self.structures()?;
        for s in &structures {
            if !host.root_srvs.contains(&(SLOT_RTAS + s.k)) {
                host.root_srvs.push(SLOT_RTAS + s.k);
            }
        }
        host.dxil = self.code().to_vec();
        // It binds what it declares: the lists its translation wants for walks through the game's memory are not among that.
        let declared = declared(self.code())?;
        for (kind, list) in [(2, &mut host.root_cbvs), (4, &mut host.root_srvs), (7, &mut host.root_uavs)] {
            let mut own: Vec<u8> = declared.iter().filter(|d| d.0 == kind).map(|d| d.1).collect();
            own.sort_unstable();
            // (What a structure's row stands for is added with it.)
            if let Some(more) = own.iter().find(|&&r| !list.contains(&r) && (kind != 7 || r < SLOT_RTAS)) {
                return Err(format!("our code binds register {more} of kind {kind}, which nothing here fills"));
            }
            *list = own;
        }
        // Our code takes every entry of its tables for the number of a view, and shows none another way.
        host.half_views.clear();
        host.half_accesses = 0;
        host.lds_meetings = [0; 2];
        let tables: BTreeSet<u8> = host.user_data.iter().filter(|u| u.root == RootType::Table).map(|u| u.slot).collect();
        host.slot_views = tables.into_iter().map(|slot| (slot, EVERY_ENTRY)).collect();
        Ok((host, structures))
    }

    /// The form with its views at registers, for a pack that binds so.
    pub(crate) fn has_registers(&self) -> bool {
        emit::lean() && self.tabled.is_some()
    }

    /// `host`, the translation with its views at registers, with our code of that form in the place of its own. An error where a register our
    /// code was written for shows something else.
    pub(crate) fn put_into_registers(&self, mut host: HostShader) -> Result<HostShader, String> {
        let (code, registers) = self.tabled.zip(self.registers).ok_or("ours has no form with registers")?;
        for line in lines(registers) {
            let n = |at: usize| line.get(at).ok_or_else(|| format!("a register's line: {line:?}")).and_then(|w| number::<u32>(w));
            let b = |at: usize| n(at).and_then(|v| u8::try_from(v).map_err(|e| e.to_string()));
            let there = match line[0] {
                "alone" | "fast" => true,
                "user" => {
                    let at = n(1)?;
                    host.user_data.iter().any(|u| {
                        u.index == at
                            && match line.get(2) {
                                Some(&"constant") => u.root == RootType::Constants,
                                Some(&"group") => u.root == RootType::Other(USER_GROUP_BASE),
                                Some(&"shifts") => u.root == RootType::Other(USER_RAW_SHIFTS),
                                _ => false,
                            }
                    })
                }
                "constants" => host.rooted.get(usize::from(b(1)?).wrapping_sub(usize::from(ROOTED_CBV))) == Some(&(b(2)?, n(3)?)),
                "raw" => {
                    let (row, end) = ((b(1)?, b(2)?, n(3)?), n(4)?);
                    let found = host.tables.raw.iter_mut().find(|r| (r.0, r.1, r.2) == row);
                    // (Ours reads whole rows, and says how far.)
                    found.map(|r| r.3 = r.3.max(end)).is_some()
                }
                "view" => host.tables.views.contains(&(b(1)?, b(2)?, n(3)?, b(4)?)),
                "unordered" => host.tables.unordered.contains(&(b(1)?, b(2)?, n(3)?, b(4)?)),
                other => return Err(format!("a register's kind: {other}")),
            };
            if !there {
                return Err(format!("our code was written for `{}`, which the translation does not have so", line.join(" ")));
            }
        }
        host.dxil = code.to_vec();
        Ok(host)
    }

    /// What our code binds, for a program that does not translate.
    pub(crate) fn interface(&self, native: &NativeProgram) -> Result<HostShader, String> {
        let text = self.interface.ok_or("nothing says what our own code binds")?;
        if clancy_native_shader::spill::is_spilled(native) {
            return Err("its words lie in memory".to_owned());
        }
        let mut host = HostShader {
            stage: native.stage,
            dxil: Vec::new(),
            user_data: Vec::new(),
            samplers: Vec::new(),
            static_samplers: Vec::new(),
            root_cbvs: Vec::new(),
            root_srvs: Vec::new(),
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
        for p in &native.layout {
            match p.root {
                RootType::Constants | RootType::Table => {
                    for dword in 0..p.sgprs.max(1) {
                        let index = u32::from(p.user_data) + dword;
                        if !host.user_data.iter().any(|u| u.index == index) {
                            host.user_data.push(UserData { index, slot: p.slot, root: p.root, dword });
                        }
                    }
                }
                RootType::Descriptor => {
                    let list = match native.used.iter().find(|u| u.slot == p.slot && u.root == p.root).map(|u| u.kind) {
                        Some(ResourceType::Cbv) => &mut host.root_cbvs,
                        Some(ResourceType::Srv) => &mut host.root_srvs,
                        Some(ResourceType::Uav) => &mut host.root_uavs,
                        kind => return Err(format!("root view {} read as {kind:?}", p.slot)),
                    };
                    if !list.contains(&p.slot) {
                        list.push(p.slot);
                    }
                }
                RootType::ImmediateSampler | RootType::ResourceHeap | RootType::SamplerHeap => {}
                RootType::Other(n) => return Err(format!("a root parameter of kind {n}")),
            }
        }
        let tables = native.used.iter().any(|u| u.root == RootType::Table && u.kind != ResourceType::Sampler);
        let mut strides = false;
        for line in lines(text) {
            match &line[..] {
                ["strides"] => strides = true,
                ["user", index, "group-base"] => {
                    let index = number(index)?;
                    if host.user_data.iter().any(|u| u.index == index) {
                        return Err(format!("word {index} twice"));
                    }
                    host.user_data.push(UserData { index, slot: 0, root: RootType::Other(USER_GROUP_BASE), dword: 0 });
                }
                ["sampler", _, a, b, c, d, compare @ ..] => {
                    let word = |w: &str| u32::from_str_radix(w.trim_start_matches("0x"), 16).map_err(|_| format!("`{w}` is no word of a sampler"));
                    let words = [word(a)?, word(b)?, word(c)?, word(d)?];
                    let mut s = StaticSampler::from_words(words);
                    if compare == ["compare"] {
                        s.filter |= 0x80;
                    }
                    host.samplers.push(words);
                    host.static_samplers.push(s);
                }
                _ => return Err(format!("a line of what it binds: {line:?}")),
            }
        }
        for (there, slot) in [(tables, SLOT_TABLES), (strides, SLOT_STRIDES), (tables || strides, SLOT_SHIFTS)] {
            if there {
                host.root_srvs.push(slot);
            }
        }
        host.user_data.sort_by_key(|u| u.index);
        Ok(host)
    }
}

/// Whether every one of ours can be read: its structures and what it binds.
#[cfg(test)]
pub(crate) fn all() -> bool {
    !OURS.is_empty() && OURS.iter().all(|o| o.structures().is_ok() && declared(o.code).is_ok())
}

/// How many of ours trace, and whether each of them has a form that does not and binds nothing the other does not.
#[cfg(test)]
pub(crate) fn tracing() -> (usize, bool) {
    let all: Vec<_> = OURS.iter().filter(|o| traces(o.code)).collect();
    let fits = |o: &Ours| o.no_rays.is_some_and(|c| !traces(c) && declared(c).is_ok_and(|own| own.iter().all(|d| declared(o.code).is_ok_and(|usual| usual.contains(d)))));
    (all.len(), all.iter().all(|o| fits(o)) && OURS.iter().filter(|o| !traces(o.code)).all(|o| o.no_rays.is_none()))
}
