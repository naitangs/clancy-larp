//! A pipeline's root signature and the plan of what stands in it, made together from its programs' binding data, so that a parameter's
//! number in the plan is its number in the signature.
//!
//! The registers are the programs' and fixed: `b0, space0` the words, `s<n>, space0` the samplers in the code, space 1 what is read
//! through addresses (`b`, `t`, `u<root parameter of the title's>`, constants from b128 on, raw buffers from t128 on, the shared views
//! t252 to t255), space 2 what is read through descriptor tables. What is chosen here is how each register is served:
//!
//! * The shared views are one table of four for all stages: one word, where a root view each would take two a stage and view.
//! * A program's words are root constants while the signature stays within D3D12's 64 words; else the longer block of the two stages
//!   becomes a constant view, then the other.
//! * What changes with nearly every draw comes first (words, then constants, then vertex and other raw buffers), what stays for a
//!   material next (tables of views, samplers), and the shared table, set once, last. Drivers keep the front of a signature closest.
//!
//! **What the signature promises the driver.** Everything is volatile (it may change until the list is executed, its data any time),
//! which is always right, but for two things that hold by how the recorder works: the four shared descriptors are written once and stay,
//! and the words behind a constant view are written to memory of their own before the list is executed and never after. The promise that
//! other data stays as it is "while set" would not hold: a table set for one draw is still set when a compute pass or a copy between two
//! draws writes what it shows, and the recorder does not set it again when it is the same one.
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;

use super::bindings::{Bindings, FIRST_SYSTEM, FIRST_TAKEN_OUT, POOL, RawBuffer, SamplerRun, Structure};
use super::desc::Stage;
use super::plan::{Plan, RootView, Run, SYSTEM_VIEWS, Samplers, StagePlan, TableCbv, TableRawSrv, TableStructure, TableView, Words, WordsAt, ranges};

/// The words a root signature holds at most.
pub const MOST_WORDS: u32 = 64;
/// What a root view (an address) and a descriptor table take of them.
const VIEW_WORDS: u32 = 2;
const TABLE_WORDS: u32 = 1;
/// The register spaces, see above.
const WORDS_SPACE: u32 = 0;
const ADDRESS_SPACE: u32 = 1;
const TABLE_SPACE: u32 = 2;

/// A root signature as D3D12 takes it, and what to set in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signature {
    /// Serialized. The same bytes are the same signature.
    pub bytes: Vec<u8>,
    pub plan: Plan,
}

/// The root signature for `stages` (their binding data, in the order of the pipeline: compute alone, or the first stage and at most one
/// pixel program). `inputs`: the vertex program reads vertex buffers. An error for programs whose bindings do not fit, with the reason.
pub fn build(stages: &[(Stage, &Bindings)], inputs: bool) -> Result<Signature, String> {
    let mut params = Params::default();
    let mut plans: Vec<StagePlan> = stages.iter().map(|&(stage, b)| empty(stage, b)).collect();

    // One kind of parameter after the other, each for all stages: the order is that of the module's notes.
    for ((plan, &(stage, b)), behind_view) in plans.iter_mut().zip(stages).zip(words_in_views(stages)) {
        let count = b.word_count();
        if count > 0 {
            let at = if behind_view { WordsAt::View { param: params.words_view(stage) } } else { WordsAt::Constants { param: params.constants(stage, count) } };
            plan.words = Some(Words { at, count, from: b.words.clone() });
        }
    }
    for (plan, &(stage, b)) in plans.iter_mut().zip(stages) {
        plan.cbvs = b.cbvs.iter().map(|c| TableCbv { slot: c.slot, entry: c.entry, end: c.end, param: params.view(stage, D3D12_ROOT_PARAMETER_TYPE_CBV, c.register) }).collect();
        plan.root_cbvs = params.root_views(stage, D3D12_ROOT_PARAMETER_TYPE_CBV, &b.root_cbvs);
    }
    for (plan, &(stage, b)) in plans.iter_mut().zip(stages) {
        let raw = |s: &RawBuffer| {
            let param = params.view(stage, D3D12_ROOT_PARAMETER_TYPE_SRV, s.register);
            TableRawSrv { shift_index: s.register - FIRST_TAKEN_OUT, slot: s.slot, entry: s.entry, max_bytes: s.max_bytes, param }
        };
        plan.raw_srvs = b.raw_srvs.iter().map(raw).collect();
        let structure = |s: &Structure| TableStructure {
            slot: s.slot,
            entry: s.entry,
            param: params.view(stage, D3D12_ROOT_PARAMETER_TYPE_SRV, s.register),
            places: s.places.then(|| params.view(stage, D3D12_ROOT_PARAMETER_TYPE_UAV, s.register)),
        };
        plan.structures = b.structures.iter().map(structure).collect();
        plan.pool = b.structures.iter().any(|s| s.places).then(|| params.view(stage, D3D12_ROOT_PARAMETER_TYPE_UAV, POOL));
        plan.root_srvs = params.root_views(stage, D3D12_ROOT_PARAMETER_TYPE_SRV, &b.root_srvs);
        plan.root_uavs = params.root_views(stage, D3D12_ROOT_PARAMETER_TYPE_UAV, &b.root_uavs);
    }
    for (plan, &(stage, b)) in plans.iter_mut().zip(stages) {
        let (own, shared) = b.split_srvs();
        let tables = own.chunks(1).chain((!shared.is_empty()).then_some(shared));
        plan.srvs = tables.map(|views| params.run(stage, D3D12_DESCRIPTOR_RANGE_TYPE_SRV, views, &b.halves)).collect();
        plan.uavs = (!b.uavs.is_empty()).then(|| params.run(stage, D3D12_DESCRIPTOR_RANGE_TYPE_UAV, &b.uavs, &b.halves)).into_iter().collect();
    }
    for (plan, &(stage, b)) in plans.iter_mut().zip(stages) {
        let run = |s: &SamplerRun| {
            let count = u32::from(s.count);
            Samplers { slot: s.slot, first: s.first, count, param: params.table(stage, D3D12_DESCRIPTOR_RANGE_TYPE_SAMPLER, u32::from(s.register), count) }
        };
        plan.samplers = b.samplers.iter().map(run).collect();
    }
    let system = stages.iter().any(|s| s.1.system).then(|| params.system());

    let dwords = params.words();
    if dwords > MOST_WORDS {
        return Err(format!("its bindings take {dwords} words of a root signature, with the constants out of it already"));
    }
    let mut slot_entries: Vec<(u8, u32)> = stages.iter().flat_map(|s| s.1.slot_entries.iter().copied()).collect();
    slot_entries.sort_unstable();
    slot_entries.dedup();
    let slot_ranges = ranges(&slot_entries);
    let samplers: Vec<D3D12_STATIC_SAMPLER_DESC> = stages.iter().flat_map(|&(stage, b)| static_samplers(b, visibility(stage))).collect();
    let bytes = serialize(&params, &samplers, flags(stages, inputs))?;
    Ok(Signature { bytes, plan: Plan { slot_entries, slot_ranges, system, stages: plans, dwords, inputs } })
}

/// The stages whose words have to go behind a constant view for the rest to fit: the longest block first.
fn words_in_views(stages: &[(Stage, &Bindings)]) -> Vec<bool> {
    let mut views = vec![false; stages.len()];
    let mut total: u32 = stages.iter().map(|(_, b)| b.word_count() + others(b)).sum::<u32>() + if stages.iter().any(|s| s.1.system) { TABLE_WORDS } else { 0 };
    let mut longest: Vec<usize> = (0..stages.len()).collect();
    longest.sort_by_key(|&i| std::cmp::Reverse(stages[i].1.word_count()));
    for i in longest {
        let count = stages[i].1.word_count();
        if total <= MOST_WORDS || count <= VIEW_WORDS {
            break;
        }
        views[i] = true;
        total -= count - VIEW_WORDS;
    }
    views
}

/// The words of a signature a stage takes besides its constants and the shared table.
fn others(b: &Bindings) -> u32 {
    let (own, shared) = b.split_srvs();
    let places = b.structures.iter().filter(|s| s.places).count();
    let structures = b.structures.len() + places + usize::from(places != 0);
    let views = b.cbvs.len() + b.raw_srvs.len() + structures + b.root_cbvs.len() + b.root_srvs.len() + b.root_uavs.len();
    let tables = own.len() + usize::from(!shared.is_empty()) + usize::from(!b.uavs.is_empty()) + b.samplers.len();
    views as u32 * VIEW_WORDS + tables as u32 * TABLE_WORDS
}

fn empty(stage: Stage, b: &Bindings) -> StagePlan {
    StagePlan {
        stage,
        words: None,
        root_srvs: Vec::new(),
        root_uavs: Vec::new(),
        root_cbvs: Vec::new(),
        cbvs: Vec::new(),
        raw_srvs: Vec::new(),
        structures: Vec::new(),
        pool: None,
        srvs: Vec::new(),
        uavs: Vec::new(),
        samplers: Vec::new(),
        halves: b.halves.clone(),
        half_ranges: ranges(&b.halves),
    }
}

fn visibility(stage: Stage) -> D3D12_SHADER_VISIBILITY {
    match stage {
        Stage::Vertex => D3D12_SHADER_VISIBILITY_VERTEX,
        Stage::Pixel | Stage::Quad => D3D12_SHADER_VISIBILITY_PIXEL,
        Stage::Mesh => D3D12_SHADER_VISIBILITY_MESH,
        Stage::Compute => D3D12_SHADER_VISIBILITY_ALL,
    }
}

/// Both heaps are open to every program, not only to those that read them by number: a signature more would cost more than the flag. The
/// stages that are not there (or, the rectangles' geometry stage, read nothing) are shut out, so that a driver need not serve them.
fn flags(stages: &[(Stage, &Bindings)], inputs: bool) -> D3D12_ROOT_SIGNATURE_FLAGS {
    let has = |stage| stages.iter().any(|s| s.0 == stage);
    let mut flags = D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED | D3D12_ROOT_SIGNATURE_FLAG_SAMPLER_HEAP_DIRECTLY_INDEXED;
    if has(Stage::Compute) {
        return flags;
    }
    flags |= D3D12_ROOT_SIGNATURE_FLAG_DENY_HULL_SHADER_ROOT_ACCESS
        | D3D12_ROOT_SIGNATURE_FLAG_DENY_DOMAIN_SHADER_ROOT_ACCESS
        | D3D12_ROOT_SIGNATURE_FLAG_DENY_GEOMETRY_SHADER_ROOT_ACCESS
        | D3D12_ROOT_SIGNATURE_FLAG_DENY_AMPLIFICATION_SHADER_ROOT_ACCESS;
    flags |= if has(Stage::Mesh) { D3D12_ROOT_SIGNATURE_FLAG_DENY_VERTEX_SHADER_ROOT_ACCESS } else { D3D12_ROOT_SIGNATURE_FLAG_DENY_MESH_SHADER_ROOT_ACCESS };
    if inputs {
        flags |= D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT;
    }
    if !has(Stage::Pixel) && !has(Stage::Quad) {
        flags |= D3D12_ROOT_SIGNATURE_FLAG_DENY_PIXEL_SHADER_ROOT_ACCESS;
    }
    flags
}

fn static_samplers(b: &Bindings, seen: D3D12_SHADER_VISIBILITY) -> impl Iterator<Item = D3D12_STATIC_SAMPLER_DESC> + '_ {
    b.static_samplers.iter().zip(0..).map(move |(s, register)| D3D12_STATIC_SAMPLER_DESC {
        Filter: D3D12_FILTER(s.filter as i32),
        AddressU: D3D12_TEXTURE_ADDRESS_MODE(s.address[0] as i32),
        AddressV: D3D12_TEXTURE_ADDRESS_MODE(s.address[1] as i32),
        AddressW: D3D12_TEXTURE_ADDRESS_MODE(s.address[2] as i32),
        MipLODBias: s.lod_bias,
        MaxAnisotropy: s.max_anisotropy,
        ComparisonFunc: D3D12_COMPARISON_FUNC(s.comparison as i32),
        BorderColor: D3D12_STATIC_BORDER_COLOR(s.border as i32),
        MinLOD: s.min_lod,
        MaxLOD: s.max_lod,
        ShaderRegister: register,
        RegisterSpace: WORDS_SPACE,
        ShaderVisibility: seen,
    })
}

/// A root parameter, without D3D12's pointers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Param {
    Constants { count: u32 },
    View { kind: D3D12_ROOT_PARAMETER_TYPE, register: u32, space: u32, flags: D3D12_ROOT_DESCRIPTOR_FLAGS },
    Table { kind: D3D12_DESCRIPTOR_RANGE_TYPE, register: u32, count: u32, space: u32, flags: D3D12_DESCRIPTOR_RANGE_FLAGS },
}

/// The parameters in the order they are added, and who sees each. Every method that adds one says its number.
#[derive(Default)]
struct Params(Vec<(D3D12_SHADER_VISIBILITY, Param)>);

impl Params {
    fn add(&mut self, seen: D3D12_SHADER_VISIBILITY, param: Param) -> u32 {
        self.0.push((seen, param));
        self.0.len() as u32 - 1
    }

    fn constants(&mut self, stage: Stage, count: u32) -> u32 {
        self.add(visibility(stage), Param::Constants { count })
    }

    /// The words behind an address: memory of the recorder's, written for this draw and never again.
    fn words_view(&mut self, stage: Stage) -> u32 {
        let flags = D3D12_ROOT_DESCRIPTOR_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE;
        self.add(visibility(stage), Param::View { kind: D3D12_ROOT_PARAMETER_TYPE_CBV, register: 0, space: WORDS_SPACE, flags })
    }

    /// An address of the engine's data.
    fn view(&mut self, stage: Stage, kind: D3D12_ROOT_PARAMETER_TYPE, register: u8) -> u32 {
        self.add(visibility(stage), Param::View { kind, register: u32::from(register), space: ADDRESS_SPACE, flags: D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE })
    }

    fn root_views(&mut self, stage: Stage, kind: D3D12_ROOT_PARAMETER_TYPE, slots: &[u8]) -> Vec<RootView> {
        slots.iter().map(|&slot| RootView { slot, param: self.view(stage, kind, slot) }).collect()
    }

    fn table(&mut self, stage: Stage, kind: D3D12_DESCRIPTOR_RANGE_TYPE, register: u32, count: u32) -> u32 {
        // (Samplers have no data to say anything of.)
        let data = if kind == D3D12_DESCRIPTOR_RANGE_TYPE_SAMPLER { D3D12_DESCRIPTOR_RANGE_FLAG_NONE } else { D3D12_DESCRIPTOR_RANGE_FLAG_DATA_VOLATILE };
        self.add(visibility(stage), Param::Table { kind, register, count, space: TABLE_SPACE, flags: D3D12_DESCRIPTOR_RANGE_FLAG_DESCRIPTORS_VOLATILE | data })
    }

    /// One table over the registers of `views` (rising, not empty), from the first to the last. `halves`: the stage's half views.
    fn run(&mut self, stage: Stage, kind: D3D12_DESCRIPTOR_RANGE_TYPE, views: &[(u8, TableView)], halves: &[(u8, u32)]) -> Run {
        let first = u32::from(views[0].0);
        let count = u32::from(views[views.len() - 1].0) - first + 1;
        let views: Vec<(u32, TableView)> = views.iter().map(|&(register, view)| (u32::from(register) - first, view)).collect();
        let is_half = views.iter().map(|(_, view)| halves.binary_search(&(view.slot, view.entry)).is_ok()).collect();
        Run { param: self.table(stage, kind, first, count), count, views, is_half }
    }

    /// The shared table. Its descriptors stay as they are; with that alone a driver may take the view of a buffer for a plain address, and a
    /// read past its end would fault where it gives nought: the bounds checks are asked for.
    fn system(&mut self) -> u32 {
        let flags = D3D12_DESCRIPTOR_RANGE_FLAG_DATA_VOLATILE | D3D12_DESCRIPTOR_RANGE_FLAG_DESCRIPTORS_STATIC_KEEPING_BUFFER_BOUNDS_CHECKS;
        self.add(D3D12_SHADER_VISIBILITY_ALL, Param::Table { kind: D3D12_DESCRIPTOR_RANGE_TYPE_SRV, register: u32::from(FIRST_SYSTEM), count: SYSTEM_VIEWS, space: ADDRESS_SPACE, flags })
    }

    fn words(&self) -> u32 {
        self.0
            .iter()
            .map(|(_, p)| match p {
                Param::Constants { count } => *count,
                Param::View { .. } => VIEW_WORDS,
                Param::Table { .. } => TABLE_WORDS,
            })
            .sum()
    }
}

fn serialize(params: &Params, samplers: &[D3D12_STATIC_SAMPLER_DESC], flags: D3D12_ROOT_SIGNATURE_FLAGS) -> Result<Vec<u8>, String> {
    // All ranges first: the parameters point at them.
    let ranges: Vec<D3D12_DESCRIPTOR_RANGE1> = params
        .0
        .iter()
        .map(|(_, p)| match *p {
            Param::Table { kind, register, count, space, flags } => {
                D3D12_DESCRIPTOR_RANGE1 { RangeType: kind, NumDescriptors: count, BaseShaderRegister: register, RegisterSpace: space, Flags: flags, OffsetInDescriptorsFromTableStart: 0 }
            }
            _ => D3D12_DESCRIPTOR_RANGE1::default(),
        })
        .collect();
    let described: Vec<D3D12_ROOT_PARAMETER1> = params
        .0
        .iter()
        .zip(&ranges)
        .map(|(&(seen, ref param), range)| {
            let (kind, value) = match *param {
                Param::Constants { count } => (
                    D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                    D3D12_ROOT_PARAMETER1_0 { Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: 0, RegisterSpace: WORDS_SPACE, Num32BitValues: count } },
                ),
                Param::View { kind, register, space, flags } => (kind, D3D12_ROOT_PARAMETER1_0 { Descriptor: D3D12_ROOT_DESCRIPTOR1 { ShaderRegister: register, RegisterSpace: space, Flags: flags } }),
                Param::Table { .. } => (
                    D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                    D3D12_ROOT_PARAMETER1_0 { DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE1 { NumDescriptorRanges: 1, pDescriptorRanges: range } },
                ),
            };
            D3D12_ROOT_PARAMETER1 { ParameterType: kind, Anonymous: value, ShaderVisibility: seen }
        })
        .collect();
    let desc = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
        Version: D3D_ROOT_SIGNATURE_VERSION_1_1,
        Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 {
            Desc_1_1: D3D12_ROOT_SIGNATURE_DESC1 {
                NumParameters: described.len() as u32,
                pParameters: described.as_ptr(),
                NumStaticSamplers: samplers.len() as u32,
                pStaticSamplers: samplers.as_ptr(),
                Flags: flags,
            },
        },
    };
    let (mut blob, mut why): (Option<ID3DBlob>, Option<ID3DBlob>) = (None, None);
    // SAFETY: everything the description points at lives until the call returns; the blobs are read within their sizes.
    unsafe {
        let text = |blob: &ID3DBlob| std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize()).to_vec();
        match D3D12SerializeVersionedRootSignature(&desc, &mut blob, Some(&mut why)) {
            Ok(()) => blob.as_ref().map(text).ok_or_else(|| "a root signature of no bytes".to_owned()),
            Err(e) => Err(format!("no root signature of its bindings: {e} {}", why.map_or(String::new(), |b| String::from_utf8_lossy(&text(&b)).trim_end_matches(['\0', '\n']).to_owned()))),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::{BTreeMap, HashMap};

    use super::super::bindings::tests::{COMPUTE, Data, MESH, PIXEL, TABLE, VERTEX, full, tracing};
    use super::super::created;
    use super::super::pack::{Pack, tests::real};
    use super::super::plan::Source;
    use super::*;

    /// A parameter as D3D12 reads it back out of the bytes: who sees it, its kind, register, space and size.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Read {
        seen: i32,
        kind: &'static str,
        register: u32,
        space: u32,
        count: u32,
    }

    fn read_back(bytes: &[u8]) -> (Vec<Read>, Vec<(i32, u32)>, D3D12_ROOT_SIGNATURE_FLAGS) {
        let mut reader: Option<ID3D12VersionedRootSignatureDeserializer> = None;
        // SAFETY: the bytes and the reader outlive the description read from them; the unions' members are those the types name.
        unsafe {
            D3D12CreateVersionedRootSignatureDeserializer(bytes.as_ptr().cast(), bytes.len(), &<ID3D12VersionedRootSignatureDeserializer as windows::core::Interface>::IID, (&raw mut reader).cast()).unwrap();
            let reader = reader.unwrap();
            let desc = &(*reader.GetRootSignatureDescAtVersion(D3D_ROOT_SIGNATURE_VERSION_1_1).unwrap()).Anonymous.Desc_1_1;
            let params = if desc.NumParameters == 0 { &[][..] } else { std::slice::from_raw_parts(desc.pParameters, desc.NumParameters as usize) };
            let samplers = if desc.NumStaticSamplers == 0 { &[][..] } else { std::slice::from_raw_parts(desc.pStaticSamplers, desc.NumStaticSamplers as usize) };
            let read = |p: &D3D12_ROOT_PARAMETER1| {
                let seen = p.ShaderVisibility.0;
                let view = |kind| { let d = p.Anonymous.Descriptor; Read { seen, kind, register: d.ShaderRegister, space: d.RegisterSpace, count: 1 } };
                match p.ParameterType {
                    D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS => { let c = p.Anonymous.Constants; Read { seen, kind: "constants", register: c.ShaderRegister, space: c.RegisterSpace, count: c.Num32BitValues } }
                    D3D12_ROOT_PARAMETER_TYPE_CBV => view("b"),
                    D3D12_ROOT_PARAMETER_TYPE_SRV => view("t"),
                    D3D12_ROOT_PARAMETER_TYPE_UAV => view("u"),
                    _ => {
                        assert_eq!(p.Anonymous.DescriptorTable.NumDescriptorRanges, 1);
                        let r = *p.Anonymous.DescriptorTable.pDescriptorRanges;
                        let kind = match r.RangeType { D3D12_DESCRIPTOR_RANGE_TYPE_SRV => "t..", D3D12_DESCRIPTOR_RANGE_TYPE_UAV => "u..", _ => "s.." };
                        Read { seen, kind, register: r.BaseShaderRegister, space: r.RegisterSpace, count: r.NumDescriptors }
                    }
                }
            };
            (params.iter().map(read).collect(), samplers.iter().map(|s| (s.ShaderVisibility.0, s.ShaderRegister)).collect(), desc.Flags)
        }
    }

    /// The signature's bytes, read back by D3D12, serve every register of the programs, each parameter is the one the plan names for it,
    /// and there is none the plan does not name.
    pub(crate) fn assert_agrees(made: &Signature, stages: &[(Stage, &Bindings)]) {
        let (params, samplers, _) = read_back(&made.bytes);
        let mut named = vec![0; params.len()];
        let mut is = |param: u32, seen: D3D12_SHADER_VISIBILITY, kind, register: u32, space, count| {
            named[param as usize] += 1;
            assert_eq!(params[param as usize], Read { seen: seen.0, kind, register, space, count }, "parameter {param}");
        };
        assert_eq!(made.plan.stages.len(), stages.len());
        let mut wanted_samplers = Vec::new();
        for (plan, &(stage, b)) in made.plan.stages.iter().zip(stages) {
            let seen = visibility(stage);
            assert_eq!(plan.stage, stage);
            assert_eq!(plan.words.as_ref().map_or(0, |w| w.count), b.word_count());
            if let Some(w) = &plan.words {
                assert_eq!(w.from, b.words);
                match w.at {
                    WordsAt::Constants { param } => is(param, seen, "constants", 0, 0, w.count),
                    WordsAt::View { param } => is(param, seen, "b", 0, 0, 1),
                }
            }
            assert_eq!((plan.cbvs.len(), plan.raw_srvs.len(), plan.samplers.len()), (b.cbvs.len(), b.raw_srvs.len(), b.samplers.len()));
            for (p, c) in plan.cbvs.iter().zip(&b.cbvs) {
                assert_eq!((p.slot, p.entry), (c.slot, c.entry));
                is(p.param, seen, "b", u32::from(c.register), 1, 1);
            }
            for (p, s) in plan.raw_srvs.iter().zip(&b.raw_srvs) {
                assert_eq!((p.slot, p.entry, p.max_bytes, p.shift_index), (s.slot, s.entry, s.max_bytes, s.register - 128));
                is(p.param, seen, "t", u32::from(s.register), 1, 1);
            }
            assert_eq!(plan.structures.len(), b.structures.len());
            for (p, s) in plan.structures.iter().zip(&b.structures) {
                assert_eq!((p.slot, p.entry, p.places.is_some()), (s.slot, s.entry, s.places));
                is(p.param, seen, "t", u32::from(s.register), 1, 1);
                p.places.iter().for_each(|&param| is(param, seen, "u", u32::from(s.register), 1, 1));
            }
            assert_eq!(plan.pool.is_some(), b.structures.iter().any(|s| s.places));
            plan.pool.iter().for_each(|&param| is(param, seen, "u", 254, 1, 1));
            for (views, slots, kind) in [(&plan.root_cbvs, &b.root_cbvs, "b"), (&plan.root_srvs, &b.root_srvs, "t"), (&plan.root_uavs, &b.root_uavs, "u")] {
                assert_eq!(&views.iter().map(|v| v.slot).collect::<Vec<_>>(), slots);
                views.iter().for_each(|v| is(v.param, seen, kind, u32::from(v.slot), 1, 1));
            }
            for (runs, views, kind) in [(&plan.srvs, &b.srvs, "t.."), (&plan.uavs, &b.uavs, "u..")] {
                let mut left = &views[..];
                for run in runs {
                    let (here, rest) = left.split_at(run.views.len());
                    let first = u32::from(here[0].0);
                    assert_eq!(run.views, here.iter().map(|v| (u32::from(v.0) - first, v.1)).collect::<Vec<_>>());
                    assert_eq!(run.views.last().unwrap().0 + 1, run.count);
                    is(run.param, seen, kind, first, 2, run.count);
                    left = rest;
                }
                assert!(left.is_empty());
            }
            for (p, s) in plan.samplers.iter().zip(&b.samplers) {
                assert_eq!((p.slot, p.first, p.count), (s.slot, s.first, u32::from(s.count)));
                is(p.param, seen, "s..", u32::from(s.register), 2, p.count);
            }
            wanted_samplers.extend((0..b.static_samplers.len() as u32).map(|n| (seen.0, n)));
        }
        assert_eq!(made.plan.system.is_some(), stages.iter().any(|s| s.1.system));
        if let Some(param) = made.plan.system {
            is(param, D3D12_SHADER_VISIBILITY_ALL, "t..", 252, 1, 4);
        }
        assert!(named.iter().all(|&n| n == 1), "each parameter named once: {named:?}");
        assert_eq!(samplers, wanted_samplers);
        let words: u32 = params.iter().map(|p| match p.kind { "constants" => p.count, "b" | "t" | "u" => 2, _ => 1 }).sum();
        assert_eq!(made.plan.dwords, words);
        assert!(words <= MOST_WORDS);
    }

    #[test]
    fn every_register_has_the_parameter_the_plan_names() {
        let mut first = Data::of(MESH).with_words(9);
        (first.roots, first.raw_srvs, first.slot_views) = ([vec![128], vec![252, 128], vec![]], vec![[128, 1, 4, 256]], vec![[1, 9], [2, 4]]);
        first.cbvs = vec![[128, 1, 2]];
        let (first, pixel) = (first.read().unwrap(), full().read().unwrap());
        let stages = [(Stage::Mesh, &first), (Stage::Quad, &pixel)];
        let made = build(&stages, false).unwrap();
        assert_agrees(&made, &stages);
        // The words of both stages come first, the shared table last; the entries of both stages stand together.
        assert_eq!([0, 1].map(|i| made.plan.stages[i].words.as_ref().unwrap().at), [WordsAt::Constants { param: 0 }, WordsAt::Constants { param: 1 }]);
        assert_eq!(made.plan.system, Some(read_back(&made.bytes).0.len() as u32 - 1));
        assert_eq!(made.plan.slot_entries, [(1, 9), (2, 1), (2, 4)]);
        assert_eq!(made.plan.slot_ranges, [(1, 0, 1), (2, 1, 3)]);
        assert_eq!(made.plan.stages[1].halves, [(1, 1), (2, 3)]);
        assert_eq!(made.plan.stages[1].half_ranges, [(1, 0, 1), (2, 1, 2)]);
        // One table for the view alone, one for the three that share it.
        assert_eq!(made.plan.stages[1].srvs.iter().map(|r| (r.count, r.views.len())).collect::<Vec<_>>(), [(1, 1), (4, 3)]);
        // The view alone is a half view; none of the shared ones, nor of the unordered ones, is.
        assert_eq!(made.plan.stages[1].srvs[0].is_half, [true]);
        assert_eq!(made.plan.stages[1].srvs[1].is_half, [false, false, false]);
        assert_eq!(made.plan.stages[1].uavs[0].is_half, [false; 2]);
    }

    #[test]
    fn structures_for_rays_have_parameters_of_their_own() {
        let b = tracing().read().unwrap();
        let stages = [(Stage::Compute, &b)];
        let made = build(&stages, false).unwrap();
        assert_agrees(&made, &stages);
        // A row of words, the raw buffer, two structures, the places of one, the pool, the title's own view, the shared table.
        assert_eq!(made.plan.dwords, 4 + 6 * 2 + 1);
        // They count where the words have to make room: with 52 of these beside the 13 it is one too many.
        let mut more = tracing();
        more.words.push([51, 0, 0, 0]);
        let more = more.read().unwrap();
        let made = build(&[(Stage::Compute, &more)], false).unwrap();
        assert!(matches!(made.plan.stages[0].words.as_ref().unwrap().at, WordsAt::View { .. }));
        for change in [(|p| p.stages[0].structures.swap(0, 1)) as fn(&mut Plan), |p| p.stages[0].structures[0].places = None, |p| p.stages[0].pool = None] {
            let mut wrong = build(&stages, false).unwrap();
            change(&mut wrong.plan);
            assert!(std::panic::catch_unwind(|| assert_agrees(&wrong, &stages)).is_err());
        }
    }

    /// What the check above is worth: it sees each kind of number in a plan that is not the signature's.
    #[test]
    fn a_plan_with_a_wrong_number_is_seen() {
        let b = full().read().unwrap();
        let stages = [(Stage::Pixel, &b)];
        let good = build(&stages, false).unwrap();
        type Change = fn(&mut Plan);
        let changes: [Change; 9] = [
            |p| p.stages[0].words.as_mut().unwrap().at = WordsAt::Constants { param: 1 },
            |p| p.stages[0].cbvs.swap(0, 1),
            |p| p.stages[0].raw_srvs[0].param += 1,
            |p| p.stages[0].raw_srvs[0].shift_index += 1,
            |p| p.stages[0].root_srvs[0].param -= 1,
            |p| p.stages[0].srvs[1].views[2].0 = 2,
            |p| p.stages[0].uavs[0].param -= 1,
            |p| p.stages[0].samplers.clear(),
            |p| p.system = None,
        ];
        for (n, change) in changes.iter().enumerate() {
            let mut wrong = good.clone();
            change(&mut wrong.plan);
            assert!(std::panic::catch_unwind(|| assert_agrees(&wrong, &stages)).is_err(), "change {n} not seen");
        }
        assert_agrees(&good, &stages);
    }

    #[test]
    fn the_same_programs_have_the_same_signature() {
        let (a, b) = (full().read().unwrap(), full().read().unwrap());
        assert_eq!(build(&[(Stage::Pixel, &a)], false), build(&[(Stage::Pixel, &b)], false));
        // The quad mask's program is told apart by its plan, not by its signature.
        assert_eq!(build(&[(Stage::Pixel, &a)], false).unwrap().bytes, build(&[(Stage::Quad, &a)], false).unwrap().bytes);
        assert_ne!(build(&[(Stage::Pixel, &a)], false).unwrap().bytes, build(&[(Stage::Compute, &a)], false).unwrap().bytes);
    }

    #[test]
    fn programs_that_read_nothing_have_a_signature_too() {
        let b = Data::of(VERTEX).read().unwrap();
        let made = build(&[(Stage::Vertex, &b)], true).unwrap();
        assert_agrees(&made, &[(Stage::Vertex, &b)]);
        assert_eq!((made.plan.dwords, made.plan.system), (0, None));
    }

    fn with_buffers(stage: u32, words: u32, buffers: u32) -> Bindings {
        let mut d = Data::of(stage).with_words(words);
        d.roots[1] = (0..buffers as u8).map(|i| 128 + i).collect();
        d.raw_srvs = (0..buffers).map(|i| [128 + i, 2, i, 0]).collect();
        d.read().unwrap()
    }

    #[test]
    fn the_longer_block_of_words_goes_behind_a_view_when_there_is_no_room() {
        let at = |a: &Bindings, b: &Bindings| {
            let stages = [(Stage::Vertex, a), (Stage::Pixel, b)];
            let made = build(&stages, true).unwrap();
            assert_agrees(&made, &stages);
            (made.plan.stages.iter().map(|s| matches!(s.words.as_ref().unwrap().at, WordsAt::View { .. })).collect::<Vec<_>>(), made.plan.dwords)
        };
        // 16 + 24 words and twelve addresses are 64: just enough.
        assert_eq!(at(&with_buffers(VERTEX, 16, 6), &with_buffers(PIXEL, 24, 6)), (vec![false, false], 64));
        assert_eq!(at(&with_buffers(VERTEX, 16, 6), &with_buffers(PIXEL, 24, 7)), (vec![false, true], 44));
        assert_eq!(at(&with_buffers(VERTEX, 24, 7), &with_buffers(PIXEL, 20, 7)), (vec![true, false], 50));
        // Of two of a length the first; and both when one is not enough.
        assert_eq!(at(&with_buffers(VERTEX, 24, 7), &with_buffers(PIXEL, 24, 7)), (vec![true, false], 54));
        assert_eq!(at(&with_buffers(VERTEX, 20, 14), &with_buffers(PIXEL, 24, 14)), (vec![true, true], 60));
    }

    #[test]
    fn programs_that_do_not_fit_are_refused() {
        let (a, b) = (with_buffers(VERTEX, 20, 16), with_buffers(PIXEL, 24, 15));
        assert!(build(&[(Stage::Vertex, &a), (Stage::Pixel, &b)], true).unwrap_err().contains("take 66 words"));
    }

    #[test]
    fn stages_that_are_not_there_are_shut_out() {
        let [vertex, mesh, pixel, compute] = [VERTEX, MESH, PIXEL, COMPUTE].map(|s| Data::of(s).with_words(1).read().unwrap());
        let flags = |stages: &[(Stage, &Bindings)], inputs| read_back(&build(stages, inputs).unwrap().bytes).2;
        let heaps = D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED | D3D12_ROOT_SIGNATURE_FLAG_SAMPLER_HEAP_DIRECTLY_INDEXED;
        let never = heaps
            | D3D12_ROOT_SIGNATURE_FLAG_DENY_HULL_SHADER_ROOT_ACCESS
            | D3D12_ROOT_SIGNATURE_FLAG_DENY_DOMAIN_SHADER_ROOT_ACCESS
            | D3D12_ROOT_SIGNATURE_FLAG_DENY_GEOMETRY_SHADER_ROOT_ACCESS
            | D3D12_ROOT_SIGNATURE_FLAG_DENY_AMPLIFICATION_SHADER_ROOT_ACCESS;
        assert_eq!(flags(&[(Stage::Compute, &compute)], false), heaps);
        assert_eq!(flags(&[(Stage::Mesh, &mesh), (Stage::Quad, &pixel)], false), never | D3D12_ROOT_SIGNATURE_FLAG_DENY_VERTEX_SHADER_ROOT_ACCESS);
        assert_eq!(
            flags(&[(Stage::Vertex, &vertex)], true),
            never | D3D12_ROOT_SIGNATURE_FLAG_DENY_MESH_SHADER_ROOT_ACCESS | D3D12_ROOT_SIGNATURE_FLAG_DENY_PIXEL_SHADER_ROOT_ACCESS | D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT
        );
    }

    #[test]
    fn a_word_from_a_table_is_told_in_the_plan() {
        let mut d = Data::of(COMPUTE);
        (d.words, d.flags) = (vec![[2, 3, TABLE, 0]], 1);
        let b = d.read().unwrap();
        let made = build(&[(Stage::Compute, &b)], false).unwrap();
        assert_eq!(made.plan.stages[0].words.as_ref().unwrap(), &Words { at: WordsAt::Constants { param: 0 }, count: 4, from: vec![(2, Source::Table { slot: 3, packed: true })] });
    }

    /// What a program declares to read (the `PSV0` part of its container, which D3D12 checks a signature against): the kind of resource,
    /// the space, the first and the last register.
    fn declared(code: &[u8]) -> Vec<(u32, u32, u32, u32)> {
        let word = |at: usize| u32::from_le_bytes(code[at..at + 4].try_into().unwrap());
        let part = (0..word(28) as usize).map(|i| word(32 + 4 * i) as usize).find(|&at| &code[at..at + 4] == b"PSV0").expect("a PSV0 part") + 8;
        // (Facts about the program, behind their length; then the number of resources, the length of a record, the records.)
        let at = part + 4 + word(part) as usize;
        let size = if word(at) == 0 { 0 } else { word(at + 4) as usize };
        (0..word(at) as usize).map(|i| at + 8 + size * i).map(|at| (word(at), word(at + 4), word(at + 8), word(at + 12))).collect()
    }

    /// Whether a parameter serves a declared resource.
    fn serves(p: &Read, (kind, space, first, last): (u32, u32, u32, u32)) -> bool {
        const SAMPLER: u32 = 1;
        const CONSTANTS: u32 = 2;
        const SRV: [u32; 3] = [3, 4, 5]; // typed, raw, structured
        const UAV: [u32; 4] = [6, 7, 8, 9]; // typed, raw, structured, structured with a counter
        let one = p.register == first && last == first;
        let within = p.register <= first && last < p.register + p.count;
        p.space == space
            && match p.kind {
                "constants" | "b" => kind == CONSTANTS && one,
                // (An address has no format: only raw and structured buffers are read through one.)
                "t" => SRV[1..].contains(&kind) && one,
                "u" => UAV[1..].contains(&kind) && one,
                "t.." => SRV.contains(&kind) && within,
                "u.." => UAV.contains(&kind) && within,
                _ => kind == SAMPLER && within,
            }
    }

    /// The binding data of every program names every register the program declares, so that D3D12 takes the signature for it: what the
    /// making of a pipeline checks, for all of them and without a driver. Also says how much a signature has that its program does not declare.
    #[test]
    #[ignore = "needs the pack of the game's programs"]
    fn every_register_of_a_program_is_in_its_signature() {
        let pack = Pack::open(&real()).unwrap();
        let (mut looked, mut unserved, mut idle) = (BTreeMap::new(), Vec::new(), BTreeMap::new());
        for (hash, stage) in pack.programs() {
            let program = pack.find(hash, stage).unwrap();
            let (params, samplers, _) = read_back(&build(&[(stage, &program.bindings)], false).unwrap().bytes);
            // The program itself, and its joined forms, which have the same bindings.
            let joined: Vec<_> = match stage {
                Stage::Mesh => super::super::joined::of(&pack, hash),
                _ => pack.joined(hash, stage).into_iter().collect(),
            };
            for (code, form) in joined.iter().map(|c| (c, "joined")).chain([(&program.code, "usual")]) {
                *looked.entry((format!("{stage:?}"), form)).or_insert(0) += 1;
                let declared = declared(code);
                for d in &declared {
                    let fixed = d.0 == 1 && d.1 == 0 && (d.2..=d.3).all(|r| samplers.iter().any(|s| s.1 == r));
                    if !fixed && !params.iter().any(|p| serves(p, *d)) {
                        unserved.push(format!("{stage:?} {hash:016x} {form}: {d:?}"));
                    }
                }
                for p in params.iter().filter(|p| !declared.iter().any(|d| serves(p, *d))) {
                    *idle.entry((format!("{stage:?}"), p.kind, p.space, p.count)).or_insert(0) += 1;
                }
            }
        }
        println!("{looked:?}\nnot served: {}: {:?}", unserved.len(), &unserved[..unserved.len().min(20)]);
        println!("parameters nobody declares (stage, kind, space, size): {idle:?}");
        assert!(unserved.is_empty());
    }

    /// (b) Every pipeline of the game has a signature: D3D12 writes it, reads it back as planned and makes it.
    #[test]
    #[ignore = "needs the pack and the list of the game's pipelines"]
    fn every_pipeline_of_the_game_has_a_signature() {
        let began = std::time::Instant::now();
        let pack = Pack::open(&real()).unwrap();
        let device = crate::d3d::tests::device().expect("a D3D12 device");
        // The programs of a pipeline and whether it reads vertex buffers are all a signature depends on.
        let mut sets: BTreeMap<_, usize> = BTreeMap::new();
        for p in created::pipelines(&created::real()).unwrap() {
            let inputs = p.vertex.is_some() && p.graphics.as_ref().is_some_and(|g| !g.inputs.is_empty());
            *sets.entry((p.compute, p.mesh, p.vertex, p.pixel, inputs)).or_default() += 1;
        }
        println!("{} pipelines of {} sets of programs, read after {:?}", sets.values().sum::<usize>(), sets.len(), began.elapsed());
        for quad in [false, true] {
            let mut made: HashMap<Vec<u8>, Vec<Plan>> = HashMap::new();
            let (mut without, mut refused, mut views, mut most, mut whole) = (BTreeMap::new(), Vec::new(), [0usize; 3], 0, 0);
            for (&(compute, mesh, vertex, pixel, inputs), &n) in &sets {
                if quad && pixel.is_none() {
                    continue;
                }
                let programs = [(Stage::Compute, compute), (Stage::Mesh, mesh), (Stage::Vertex, vertex), (if quad { Stage::Quad } else { Stage::Pixel }, pixel)];
                let programs: Result<Vec<_>, _> = programs.into_iter().filter_map(|(stage, hash)| hash.map(|h| pack.program(h, stage).map(|p| (stage, p)))).collect();
                let programs = match programs {
                    Ok(programs) => programs,
                    Err(why) => {
                        *without.entry(why).or_insert(0) += n;
                        continue;
                    }
                };
                let stages: Vec<(Stage, &Bindings)> = programs.iter().map(|(stage, p)| (*stage, &*p.bindings)).collect();
                match build(&stages, inputs) {
                    Ok(signature) => {
                        assert_agrees(&signature, &stages);
                        let behind = signature.plan.stages.iter().filter(|s| s.words.as_ref().is_some_and(|w| matches!(w.at, WordsAt::View { .. }))).count();
                        (views[behind], most, whole) = (views[behind] + n, most.max(signature.plan.dwords), whole + n);
                        let plans = made.entry(signature.bytes).or_insert_with_key(|bytes| {
                            // SAFETY: the bytes D3D12 just wrote.
                            unsafe { device.CreateRootSignature::<ID3D12RootSignature>(0, bytes) }.expect("the card's root signature");
                            Vec::new()
                        });
                        if !plans.contains(&signature.plan) {
                            plans.push(signature.plan);
                        }
                    }
                    Err(why) => refused.push((n, why)),
                }
            }
            println!(
                "quad {quad}: {whole} pipelines with {} signatures and {} plans, at most {most} words; words behind a view in one stage: {}, in two: {}; without a program: {} ({} programs); refused: {refused:?}",
                made.len(),
                made.values().map(Vec::len).sum::<usize>(),
                views[1],
                views[2],
                without.values().sum::<usize>(),
                without.len()
            );
            assert!(refused.is_empty());
        }
        println!("done after {:?}", began.elapsed());
    }
}
