//! Light in the place of what rays would find, while nothing is built for them (`docs/PC_RENDER.md`, "Without rays").
//!
//! The engine asks rays for the light that comes from walls and floors, for what is reflected where the screen does not show it, and for the light in
//! the air of a room. Without structures they find nothing, and its programs leave the sky's light everywhere or none. Right after such a program a
//! pass of ours puts an estimate there: the light the surfaces on the screen sent out in the frame before, in 64x36 cells, gathered at 160x90 points
//! by how much of what is around each they cover.
//!
//! What was seen in every direction of the world is remembered besides (`remember` in the shader). The rays of the engine's probes and of its
//! reflections find in it what is where they go (`answer`, `reflect_light`), and with its probes' rays answered the engine makes the light of
//! surfaces itself: then nothing is put over it. For that the camera is taken from the constants of the engine's programs.
//!
//! All of this, and where the programs have what is needed, is from Clancy's `ambient.rs`, `mirror.rs` and `light_records.rs` (GPL-3.0-or-later;
//! that a stand-in can be put there is a find of one of its contributors).
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicU64};

use clancy_native_game::settings::Light;

use super::*;
use crate::render::desc::Pipeline;
use crate::render::decode::pc_format;
use crate::render::rays::own_buffer;
use crate::render::rr::{VIEW, View};

/// What a program of the engine's does that something of ours follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    /// Has the light of surfaces that comes from others ready.
    Resolves,
    /// The same, by programs that have all they write one entry further on.
    ResolvesFurther,
    /// Keeps the light the visible surfaces send out.
    Keeps,
    /// Adds the lamps' light to what the air scatters.
    Air,
    /// The same for what one sees through, and particles.
    Transparent,
    /// Gives rays of reflections that found nothing the sky's light.
    Misses,
    /// Gives rays of its probes that found nothing the sky's light.
    Probes,
    /// Measures light at places of the engine's choosing.
    Measures,
    /// Makes the mask of a mirror's view from its colours.
    MirrorColours,
    /// Draws the sky into a mirror's view, when all else in it is lit.
    MirrorSky,
}

/// By the sums of their programs ([`crate::render::created::hash`]).
pub(super) const ROLES: [(u64, Role); 15] = [
    (0x2fc5_d11e_ce80_c884, Role::Resolves),
    (0x34fb_51b8_a031_2e82, Role::Resolves),
    (0x5053_352a_c437_0ca1, Role::Resolves),
    (0x2bed_88a0_3a2f_5558, Role::Resolves),
    (0xcf76_6305_7382_2d04, Role::ResolvesFurther),
    (0x3b4f_6eb5_edb7_9848, Role::ResolvesFurther),
    (0xe6d8_226a_6870_f577, Role::Keeps),
    (0xb7de_1a80_5fbb_ac3c, Role::Air),
    (0x0b92_2bb7_5dab_88ed, Role::Transparent),
    (0x06bb_6e72_8c7c_99bf, Role::Misses),
    (0xb48d_48f8_304e_5bd3, Role::Probes),
    (0xb957_ea3d_2463_8c72, Role::Measures),
    (0x12ac_f5ee_639f_2bd7, Role::MirrorColours),
    (0x61e9_8125_98bd_0254, Role::MirrorColours),
    (0xb40b_64d9_7932_f31d, Role::MirrorSky),
];

pub(crate) fn role_of(of: &Pipeline) -> Option<Role> {
    let hash = of.compute.or(of.pixel)?;
    ROLES.iter().find(|r| r.0 == hash).map(|r| r.1)
}

/// The engine's root parameter and the entry of its table where a program has a view.
type Place = (u8, u32);
/// What the program writes that a pass of ours goes over.
fn written(role: Role) -> Place {
    (1, match role {
        Role::Resolves => 22,
        Role::ResolvesFurther => 23,
        Role::Keeps => 2,
        Role::Air => 4,
        Role::Transparent | Role::Measures => 3,
        _ => 13,
    })
}
/// The picture's depth, for the program of [`Role::Misses`].
const DEPTH_OF_MISSES: Place = (0, 125);
/// The camera's constants, for some programs of [`Role::Resolves`] and for the others, for that of [`Role::Misses`] and for that of [`Role::Probes`].
const CAMERA: [Place; 2] = [(1, 27), (1, 28)];
const CAMERA_OF_MISSES: [Place; 1] = [(1, 15)];
const CAMERA_OF_PROBES: [Place; 1] = [(1, 16)];
/// The rays of the program of [`Role::Misses`], with the normals they are mirrored at.
const RAYS: Place = (1, 11);
/// What the first root constant of that program says its rays are from; from 2 on it is water, which keeps its sky.
const OPAQUE: u32 = 0;
const SEEN_THROUGH: u32 = 1;
/// The bytes of one place's light, and by how much more than the light around it is lit: with less a phone's screen is dark.
const MEASURED: u64 = 56;
const MEASURED_TIMES: f32 = 3.0;

/// For the program of [`Role::Probes`]: the constants that say, with the first root constant, which list of rays it goes through, and their word
/// there; which list that is, how many rays each has, where each begins, the lists, the rays, the probes; and the light of the rays.
const LISTS_OF_PROBES: (Place, u64) = ((1, 17), 76);
const READ_OF_PROBES: [Place; 6] = [(1, 8), (1, 6), (1, 10), (1, 11), (0, 7), (1, 12)];
const LIGHT_OF_RAYS: Place = (1, 14);

/// The player's choices, as the bits of floats.
struct Choices {
    share: AtomicU32,
    neutral: AtomicU32,
    reflections: AtomicU32,
    air: AtomicU32,
    mirror: AtomicU32,
    probes: AtomicU32,
}
static CHOICES: Choices = Choices {
    share: AtomicU32::new(0.8f32.to_bits()),
    neutral: AtomicU32::new(0),
    reflections: AtomicU32::new(0),
    air: AtomicU32::new(1f32.to_bits()),
    mirror: AtomicU32::new(1f32.to_bits()),
    probes: AtomicU32::new(1f32.to_bits()),
};

/// The player chooses (nothing: as it usually is). They count from the next frame on, and only without rays.
pub(crate) fn set(of: Light, value: Option<f64>) {
    let (to, usual, most) = match of {
        Light::Estimate => (&CHOICES.share, 0.8, 4.0),
        Light::Neutral => (&CHOICES.neutral, 0.0, 2.0),
        Light::Reflections => (&CHOICES.reflections, 0.0, 1.0),
        Light::Air => (&CHOICES.air, 1.0, 16.0),
        Light::Mirror => (&CHOICES.mirror, 1.0, 16.0),
        Light::Probes => (&CHOICES.probes, 1.0, 1.0),
        _ => return,
    };
    let value = value.filter(|v| v.is_finite()).map_or(usual, |v| v as f32).clamp(0.0, most);
    to.store(value.to_bits(), Relaxed);
}

/// Of one moment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Wanted {
    pub(super) share: f32,
    pub(super) neutral: f32,
    pub(super) reflections: f32,
    pub(super) air: f32,
    pub(super) mirror: f32,
    /// Rays get what was seen where they go.
    pub(super) probes: bool,
}

impl Wanted {
    pub(super) fn now() -> Wanted {
        let of = |v: &AtomicU32| f32::from_bits(v.load(Relaxed));
        let c = &CHOICES;
        Wanted { share: of(&c.share), neutral: of(&c.neutral), reflections: if super::super::light::software() { of(&c.reflections).max(1.0) } else { of(&c.reflections) }, air: of(&c.air), mirror: of(&c.mirror), probes: of(&c.probes) > 0.0 }
    }

    /// Whether anything of ours follows the engine's program.
    pub(super) fn follows(&self, role: Role) -> bool {
        match role {
            Role::Resolves | Role::ResolvesFurther | Role::Transparent | Role::Measures => self.share > 0.0,
            Role::Probes => self.share > 0.0 && self.probes,
            Role::Keeps => self.share > 0.0 || self.reflections > 0.0,
            Role::Air => self.share > 0.0 && self.air > 0.0,
            Role::Misses => self.reflections > 0.0,
            Role::MirrorColours | Role::MirrorSky => self.share > 0.0 && self.mirror > 0.0,
        }
    }
}

/// Ours, in the order of [`CODE`].
#[derive(Clone, Copy, Debug)]
enum Part {
    Keep,
    Mean,
    Place,
    Gather,
    GatherMore,
    Raise,
    Air,
    Reflect,
    Bound,
    Neutral,
    Nothing,
    Measured,
    View,
    Remember,
    Surround,
}
const CODE: [&[u8]; 15] = [
    include_bytes!("../../shaders/estimate_keep.dxil"),
    include_bytes!("../../shaders/estimate_mean.dxil"),
    include_bytes!("../../shaders/estimate_place.dxil"),
    include_bytes!("../../shaders/estimate_gather.dxil"),
    include_bytes!("../../shaders/estimate_gather_more.dxil"),
    include_bytes!("../../shaders/estimate_raise.dxil"),
    include_bytes!("../../shaders/estimate_clear_air.dxil"),
    include_bytes!("../../shaders/estimate_reflect_light.dxil"),
    include_bytes!("../../shaders/estimate_bound_light.dxil"),
    include_bytes!("../../shaders/estimate_neutral.dxil"),
    include_bytes!("../../shaders/estimate_nothing.dxil"),
    include_bytes!("../../shaders/estimate_measured.dxil"),
    include_bytes!("../../shaders/estimate_view.dxil"),
    include_bytes!("../../shaders/estimate_remember.dxil"),
    include_bytes!("../../shaders/estimate_surround.dxil"),
];
const CORNER: &[u8] = include_bytes!("../../shaders/estimate_corner.dxil");
const ANSWER: &[u8] = include_bytes!("../../shaders/estimate_answer.dxil");
const MIRROR: &[u8] = include_bytes!("../../shaders/estimate_mirror.dxil");

/// The bytes of what is kept from frame to frame, as `shaders/estimate.hlsl` has it: the cells and the points.
const CELLS: u64 = 64 * 36;
/// (Behind the cells: the camera, where it was, and the light from 32x32 directions and how far off it is, now and in the frame before.)
const CELL_BYTES: u64 = (79 * CELLS + 2 + 5 + 4 * 32 * 32) * 16;
const POINT_BYTES: u64 = (160 * 90 * 16 + 2) * 16;

/// The words of the shader's `Set`.
const WORDS: usize = 24;
/// Of its `has`.
const HAS_CAMERA: u32 = 1;
const HAS_RAYS: u32 = 2;

/// What our passes are given.
#[derive(Clone, Copy)]
struct Given {
    level: f32,
    other: f32,
    /// Of the depth.
    size: [u32; 2],
    count: u32,
    camera: Option<View>,
    /// Without a camera, the one known before is not gone by any longer.
    forgets: bool,
    rays: bool,
}

impl Given {
    fn new([level, other]: [f32; 2], size: [u32; 2]) -> Given {
        Given { level, other, size, count: 0, camera: None, forgets: false, rays: false }
    }

    fn words(&self) -> [u32; WORDS] {
        let mut words = [0; WORDS];
        words[..5].copy_from_slice(&[self.level.to_bits(), self.other.to_bits(), self.size[0], self.size[1], self.count]);
        words[6] = if self.camera.is_some() { HAS_CAMERA } else { 0 } | if self.rays { HAS_RAYS } else { 0 };
        if let Some(v) = &self.camera {
            let [near, half_x, half_y] = v.reach();
            let rows = v.axes().into_iter().chain([v.eye()]).zip([near, half_x, half_y, 0.0]);
            for (to, ([x, y, z], w)) in words[8..].chunks_exact_mut(4).zip(rows) {
                to.copy_from_slice(&[x, y, z, w].map(f32::to_bits));
            }
        }
        words
    }
}

/// Where the card has what they read and write: the depth, the rays (the depth again if there are none), and the picture.
#[derive(Clone, Copy)]
struct Tables {
    depth: D3D12_GPU_DESCRIPTOR_HANDLE,
    rays: D3D12_GPU_DESCRIPTOR_HANDLE,
    image: D3D12_GPU_DESCRIPTOR_HANDLE,
}

type Groups = (Part, [u32; 2], u32);

const PLACE: Groups = (Part::Place, [8, 9], 1);
const GATHER: Groups = (Part::Gather, [5, 90], 1);

/// The engine makes the light itself in frame `now`, if the rays of its probes were `last` answered in that one or not long ago. (One frame without says
/// nothing. Its lists are recorded by several threads, and the one that resolves the light may be the first; and the engine leans on the frames before.
/// Whoever put the light over the picture for just those frames made all that no lamp lights dark at night, and bright again some frames later.)
fn makes_its_own(last: u64, now: u64) -> bool {
    const NOT_LONG: u64 = 60;
    last != u64::MAX && now.saturating_sub(last) <= NOT_LONG
}

/// What follows where the engine resolves its light, over a picture of so many groups. `answered`: it has made that light itself, and nothing is put
/// over it. Then the surfaces beside a point's own ([`Part::GatherMore`]) have no reader; the air, reflections and mirrors read the points' own.
fn behind_the_light(groups: [u32; 2], answered: bool) -> Vec<Groups> {
    let mut parts = vec![PLACE, GATHER];
    if !answered {
        parts.extend([(Part::GatherMore, [450, 1], 1), (Part::Raise, groups, 1)]);
    }
    parts
}

/// What follows where reflections find nothing. (They read a point's own surface, and none of those beside it.)
fn behind_reflections(groups: [u32; 2]) -> [Groups; 3] {
    [PLACE, GATHER, (Part::Reflect, groups, 1)]
}

struct Passes {
    signature: ID3D12RootSignature,
    parts: Vec<ID3D12PipelineState>,
    /// For a mirror's view, by the format of what is drawn into.
    mirror: Mutex<Vec<(u32, Option<ID3D12PipelineState>)>>,
    cells: ID3D12Resource,
    points: ID3D12Resource,
    /// The program that answers the rays of the engine's probes, which has a signature of its own.
    answers: (ID3D12RootSignature, ID3D12PipelineState),
}

/// The colours of a mirror's view as its mask was made from them, or the depth the light was resolved by: the texture's object, its description, its number, the view, and the frame.
#[derive(Clone, Copy)]
struct Colours {
    object: usize,
    shape: [u32; 14],
    id: u32,
    words: Option<[u32; 10]>,
    frame: u64,
}

/// What the renderer keeps for it.
pub(super) struct Estimate {
    /// Nothing is built for rays in this run.
    pub(super) without_rays: AtomicBool,
    passes: OnceLock<Option<Passes>>,
    /// The depth of the picture the engine last resolved light for.
    depth: Mutex<Option<Colours>>,
    colours: Mutex<Option<Colours>>,
    /// The frame the rays of the engine's probes last were answered in.
    answered: AtomicU64,
    /// The frame whose light was resolved last.
    resolved: AtomicU64,
    /// The roles somebody followed already (for the log).
    said: AtomicU32,
}

impl Default for Estimate {
    fn default() -> Estimate {
        Estimate { without_rays: AtomicBool::new(!crate::render::light::rays()), passes: OnceLock::new(), colours: Mutex::default(), depth: Mutex::default(), answered: AtomicU64::new(u64::MAX), resolved: AtomicU64::new(u64::MAX), said: AtomicU32::new(0) }
    }
}

// SAFETY: D3D12 objects are free-threaded; the rest is behind locks.
unsafe impl Send for Estimate {}
// SAFETY: as above.
unsafe impl Sync for Estimate {}

fn code(bytes: &[u8]) -> D3D12_SHADER_BYTECODE {
    D3D12_SHADER_BYTECODE { pShaderBytecode: bytes.as_ptr().cast(), BytecodeLength: bytes.len() }
}

impl Passes {
    fn new(device: &ID3D12Device) -> Result<Passes, String> {
        // SAFETY: plain creations; programs of ours, whose root signature stands in each of them.
        let (signature, parts, answers) = unsafe {
            let signature: ID3D12RootSignature = device.CreateRootSignature(0, CODE[0]).map_err(err("the light estimate's root signature"))?;
            let own: ID3D12RootSignature = device.CreateRootSignature(0, ANSWER).map_err(err("the root signature for the rays of probes"))?;
            let make = |signature: &ID3D12RootSignature, bytes: &[u8]| {
                let mut desc =
                    D3D12_COMPUTE_PIPELINE_STATE_DESC { pRootSignature: std::mem::ManuallyDrop::new(Some(signature.clone())), CS: code(bytes), ..Default::default() };
                let made = device.CreateComputePipelineState::<ID3D12PipelineState>(&desc);
                std::mem::ManuallyDrop::drop(&mut desc.pRootSignature);
                made.map_err(err("a program of the light estimate"))
            };
            let parts = CODE.iter().map(|c| make(&signature, c)).collect::<Result<Vec<_>, _>>()?;
            let answer = make(&own, ANSWER)?;
            (signature, parts, (own, answer))
        };
        // (New memory of the card's is nought: nothing is kept yet, which the programs ask first.)
        Ok(Passes { signature, parts, mirror: Mutex::default(), cells: own_buffer(device, CELL_BYTES)?, points: own_buffer(device, POINT_BYTES)?, answers })
    }

    /// Records passes of ours. The list's state for dispatches is ours then.
    ///
    /// # Safety
    /// An open list with the heap of the tables, which show what the parts read and write in the layouts they need.
    unsafe fn record(&self, list: &ID3D12GraphicsCommandList7, given: &Given, at: Tables, parts: &[Groups]) {
        let words = given.words();
        // SAFETY: the caller's; buffers and programs that live as long as the renderer.
        unsafe {
            barrier(list, true);
            list.SetComputeRootSignature(&self.signature);
            list.SetComputeRoot32BitConstants(0, words.len() as u32, words.as_ptr().cast(), 0);
            list.SetComputeRootDescriptorTable(1, at.depth);
            list.SetComputeRootDescriptorTable(2, at.image);
            list.SetComputeRootUnorderedAccessView(3, self.cells.GetGPUVirtualAddress());
            list.SetComputeRootUnorderedAccessView(4, self.points.GetGPUVirtualAddress());
            list.SetComputeRootDescriptorTable(5, at.rays);
            let camera: &[Groups] = if given.camera.is_some() || given.forgets { &[(Part::View, [1, 1], 1)] } else { &[] };
            for &(part, [x, y], z) in camera.iter().chain(parts) {
                list.SetPipelineState(&self.parts[part as usize]);
                list.Dispatch(x, y, z);
                barrier(list, false);
            }
        }
    }

    /// Gives the light of what was seen where they go to up to `most` rays, by the addresses of what [`READ_OF_PROBES`] and [`LIGHT_OF_RAYS`] name.
    ///
    /// # Safety
    /// An open list; buffers of the sizes the engine's program takes them for, which the card may read, and write the last.
    unsafe fn answer(&self, list: &ID3D12GraphicsCommandList7, given: &Given, at: [u64; 7], most: u32) {
        let words = given.words();
        // SAFETY: the caller's; a program of ours that lives as long as the renderer.
        unsafe {
            barrier(list, true);
            list.SetComputeRootSignature(&self.answers.0);
            list.SetComputeRoot32BitConstants(0, words.len() as u32, words.as_ptr().cast(), 0);
            list.SetComputeRootUnorderedAccessView(1, self.cells.GetGPUVirtualAddress());
            for (i, &at) in at[..6].iter().enumerate() {
                list.SetComputeRootShaderResourceView(2 + i as u32, at);
            }
            list.SetComputeRootUnorderedAccessView(8, at[6]);
            list.SetPipelineState(&self.answers.1);
            list.Dispatch(most.div_ceil(32).min(65535), 1, 1);
            barrier(list, false);
        }
    }

    /// The pipeline that adds light into a target of `format`.
    fn mirror(&self, device: &ID3D12Device, format: u32) -> Option<ID3D12PipelineState> {
        let mut made = self.mirror.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, p)) = made.iter().find(|m| m.0 == format) {
            return p.clone();
        }
        let mut blend = D3D12_BLEND_DESC::default();
        blend.RenderTarget[0] = D3D12_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            SrcBlend: D3D12_BLEND_ONE,
            DestBlend: D3D12_BLEND_ONE,
            BlendOp: D3D12_BLEND_OP_ADD,
            SrcBlendAlpha: D3D12_BLEND_ZERO,
            DestBlendAlpha: D3D12_BLEND_ONE,
            BlendOpAlpha: D3D12_BLEND_OP_ADD,
            RenderTargetWriteMask: 0xf,
            ..Default::default()
        };
        let mut formats = [DXGI_FORMAT_UNKNOWN; 8];
        formats[0] = DXGI_FORMAT(format as i32);
        let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::ManuallyDrop::new(Some(self.signature.clone())),
            VS: code(CORNER),
            PS: code(MIRROR),
            BlendState: blend,
            SampleMask: u32::MAX,
            RasterizerState: D3D12_RASTERIZER_DESC { FillMode: D3D12_FILL_MODE_SOLID, CullMode: D3D12_CULL_MODE_NONE, DepthClipEnable: true.into(), ..Default::default() },
            PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            NumRenderTargets: 1,
            RTVFormats: formats,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        // SAFETY: the description names programs and a signature that live for the call.
        let p = unsafe { device.CreateGraphicsPipelineState::<ID3D12PipelineState>(&desc) };
        // SAFETY: made above, and not used again.
        unsafe { std::mem::ManuallyDrop::drop(&mut desc.pRootSignature) };
        let p = p.inspect_err(|e| tracing::warn!("mirror light: none into format {format}: {e}")).ok();
        made.push((format, p.clone()));
        p
    }
}

/// What our programs wrote is there for the next; with `all` what anybody did before is over (a mirror's pixels read our cells).
fn barrier(list: &ID3D12GraphicsCommandList7, all: bool) {
    let (sync, access) = if all {
        (D3D12_BARRIER_SYNC_ALL, D3D12_BARRIER_ACCESS_COMMON)
    } else {
        (D3D12_BARRIER_SYNC_COMPUTE_SHADING, D3D12_BARRIER_ACCESS_UNORDERED_ACCESS)
    };
    let all = D3D12_GLOBAL_BARRIER { SyncBefore: sync, SyncAfter: sync, AccessBefore: access, AccessAfter: access };
    let group = D3D12_BARRIER_GROUP { Type: D3D12_BARRIER_TYPE_GLOBAL, NumBarriers: 1, Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &all } };
    // SAFETY: a list of the caller's; the barrier lives for the call.
    unsafe { list.Barrier(&[group]) };
}

/// The formats of a depth texture; 32 bits of depth alone if `whole`.
fn is_depth(format: u32, whole: bool) -> bool {
    matches!(pc_format(format), 19 | 20 | 39 | 40) || !whole && matches!(pc_format(format), 44 | 45)
}

/// A texture at an entry.
struct Seen {
    slot: u32,
    object: usize,
    tex: Arc<Tex>,
    words: Option<[u32; 10]>,
}

impl Seen {
    fn size(&self) -> [u32; 2] {
        [self.tex.title.width as u32, self.tex.title.height]
    }
    /// It is the depth of a depth texture, not its stencil.
    fn shows_depth(&self, whole: bool) -> bool {
        let t = &self.tex.title;
        is_depth(t.format, whole) && !t.volume() && t.samples == 1 && self.tex.view(self.words.as_ref(), false).is_some_and(|(w, part)| part.plane == 0 && w[1] == 4)
    }
}

impl Seen {
    /// A whole number a texel.
    fn shows_words(&self) -> bool {
        let t = &self.tex.title;
        !t.volume() && t.samples == 1 && self.tex.view(self.words.as_ref(), false).is_some_and(|(w, _)| w[1] == 4 && w[0] == 42)
    }
}

impl Recorder {
    /// What the program of the last draw or dispatch does that something of ours follows, while nothing is built for rays.
    #[inline]
    pub(super) fn role(&self) -> Option<Role> {
        let role = self.program.as_ref()?.1.role?;
        self.r.estimate.without_rays.load(Relaxed).then_some(role)
    }

    /// What a program of the engine's has at an entry, if it is a texture of the card's.
    ///
    /// # Safety
    /// Behind [`Recorder::arguments`] for it.
    unsafe fn seen(&mut self, n: usize, roots: &Roots, (param, entry): Place) -> Option<Seen> {
        let i = roots.table_at(param)?;
        // SAFETY: the caller's: the records are bound now.
        let (slot, says) = unsafe {
            let record = self.cell(n, i, entry).record;
            if record == 0 {
                return None;
            }
            (self.slot_of(n, i, entry), self.r.views.read(record)?)
        };
        let (object, words) = match says {
            Says::Shader { resource, desc } | Says::Unordered { resource, desc } => (resource.object, desc),
            Says::Placed { resource, desc, .. } if resource[0] != D3D12_RESOURCE_DIMENSION_BUFFER.0 as u32 => {
                let address = self.r.space.title_address(u64::from(desc[10]) | u64::from(desc[11]) << 32);
                let object = self.r.textures.target_at(address).or_else(|| self.r.textures.copied_at(address))?;
                (object, desc[..10].try_into().ok())
            }
            _ => return None,
        };
        Some(Seen { slot, object, tex: self.r.textures.get(object)?, words })
    }

    /// The first texture a program reads (two dimensions, no whole numbers) that `fits`; else the first that does of what it takes from the heap by
    /// its number alone. Programs of ours without a form with registers take all their textures so, and only `fits` tells what those are.
    ///
    /// # Safety
    /// As [`Self::seen`].
    unsafe fn read_by(&mut self, n: usize, roots: &Roots, plan: &Plan, fits: impl Fn(&Seen) -> bool) -> Option<Seen> {
        const FLAT: u8 = 2;
        let views = plan.stages.iter().flat_map(|s| &s.srvs).flat_map(|run| &run.views).filter(|(_, v)| v.shape == FLAT).map(|(_, v)| (v.slot, v.entry));
        for place in views.chain(plan.slot_entries.iter().copied()) {
            // SAFETY: the caller's.
            if let Some(seen) = unsafe { self.seen(n, roots, place) }.filter(&fits) {
                return Some(seen);
            }
        }
        None
    }

    fn passes<'a>(&self) -> Option<&'a Passes> {
        let r = self.shared();
        let make = || Passes::new(&r.device).inspect_err(|e| tracing::warn!("light estimate: none: {e}")).ok();
        r.estimate.passes.get_or_init(make).as_ref()
    }

    /// The program of [`Role::Misses`] is left out: nearly every ray comes to it, and floors seen at a slant would be white with the sky. With the
    /// estimate for reflections it runs, and the estimate goes over it. (Without, a road's far end that mirrors is black where the screen has
    /// nothing for it.)
    pub(super) fn misses_nothing(&self, pipe: Pipe) -> bool {
        match ctx!(self, pipe.values().1, u32) {
            OPAQUE | SEEN_THROUGH => !Wanted::now().follows(Role::Misses),
            _ => false,
        }
    }

    /// In place of that program: what its rays reflect is nothing.
    ///
    /// # Safety
    /// As [`Self::follow`].
    pub(super) unsafe fn reflect_nothing(&mut self, list: &ID3D12GraphicsCommandList7, pipe: Pipe) {
        // SAFETY: the caller's.
        unsafe {
            let Some(roots) = pipe.roots(self.ctx) else { return };
            let image = self.seen(1, &roots, written(Role::Misses));
            match image.filter(|i| pc_format(i.tex.title.format) == 26 && !i.tex.title.volume()) {
                Some(image) => self.run_passes(list, &image, image.slot, None, Given::new([0.0; 2], [0; 2]), &[(Part::Nothing, image.size().map(|s| s.div_ceil(8)), 1)]),
                None => self.r.why("reflections without rays: no picture to clear"),
            }
        }
    }

    /// Passes of ours over `image`, with `depth` and `rays` (slots). The list's state for dispatches is ours then.
    unsafe fn run_passes(&mut self, list: &ID3D12GraphicsCommandList7, image: &Seen, depth: u32, rays: Option<&Seen>, given: Given, parts: &[Groups]) {
        let Some(p) = self.passes() else { return };
        let views = self.r.views.clone();
        let at = Tables { depth: views.card(depth), rays: views.card(rays.map_or(depth, |r| r.slot)), image: views.card(image.slot) };
        // SAFETY: a list with the views' heap; the engine's program has just used what the slots show, in the layouts they need.
        unsafe { p.record(list, &Given { rays: rays.is_some(), ..given }, at, parts) };
        self.forget_state(1);
    }

    /// The camera the engine's program resolves light for.
    ///
    /// # Safety
    /// As [`Self::follow`].
    unsafe fn camera(&mut self, pipe: Pipe, places: &[Place]) -> Option<View> {
        places.iter().find_map(|&(slot, entry)| {
            // SAFETY: the caller's; so many bytes are read into as many of ours.
            unsafe {
                let Some(Says::Constant { address, size }) = self.says(pipe, slot, entry) else { return None };
                let space = &self.r.space;
                let mut bytes = [0u8; VIEW];
                let read = size as usize >= VIEW && space.read(space.title_address(address), bytes.as_mut_ptr(), VIEW as u64);
                if read { View::of(&bytes) } else { None }
            }
        })
    }

    /// The depth the engine last resolved light by, if it is of this frame's picture or the last one's and twice `size`, with a view of ours.
    fn depth_of_scene(&mut self, size: [u32; 2]) -> Option<Seen> {
        let r = self.shared();
        let noted = *r.estimate.depth.lock().unwrap_or_else(|e| e.into_inner());
        let d = noted.filter(|d| r.space.frames().wrapping_sub(d.frame) <= 2)?;
        let tex = r.textures.get(d.object).filter(|t| t.id == d.id)?;
        if tex.title.width.abs_diff(2 * u64::from(size[0])) > 1 || tex.title.height.abs_diff(2 * size[1]) > 1 {
            return None;
        }
        let slot = self.ring_slots(1);
        r.views.own(slot, d.object, &d.shape, d.words.as_ref(), false);
        Some(Seen { slot, object: d.object, tex, words: d.words })
    }

    /// The pipeline and the arguments of one kind are set anew for the engine's next work.
    fn forget_state(&mut self, n: usize) {
        self.state = 0;
        self.sets[n].anew(0);
    }

    fn say_once(&self, role: Role, size: [u32; 2], with: f32) {
        let bit = 1 << role as u32;
        if self.r.estimate.said.fetch_or(bit, Relaxed) & bit == 0 {
            tracing::info!("light estimate: follows the engine's program that {role:?}, {}x{}, at {with}", size[0], size[1]);
        }
    }

    /// Behind a dispatch of the engine's program of `role`, with nothing built for rays.
    ///
    /// # Safety
    /// The dispatch was recorded just now, with [`Recorder::arguments`]; the context's thread.
    pub(super) unsafe fn follow(&mut self, list: &ID3D12GraphicsCommandList7, pipe: Pipe, plan: &Plan, role: Role) {
        let wanted = Wanted::now();
        if !wanted.follows(role) || role == Role::Misses && ctx!(self, pipe.values().1, u32) > SEEN_THROUGH {
            return;
        }
        // SAFETY: the caller's.
        unsafe {
            let Some(roots) = pipe.roots(self.ctx) else { return };
            if role == Role::Measures {
                return self.light_measured(list, pipe, &roots, wanted.share);
            }
            if role == Role::Probes {
                return self.answer_rays(list, pipe, &roots, wanted.share);
            }
            let volume = matches!(role, Role::Air | Role::Transparent);
            let resolves = matches!(role, Role::Resolves | Role::ResolvesFurther);
            let format = if resolves { 42 } else { 26 };
            // (Without the light by probes all is as it was before there was any.)
            let at = if role == Role::ResolvesFurther && !wanted.probes { Role::Resolves } else { role };
            let image = self.seen(1, &roots, written(at));
            let Some(image) = image.filter(|i| pc_format(i.tex.title.format) == format && i.tex.title.volume() == volume) else {
                return self.r.why(&format!("light estimate: not where the engine {role:?}: another picture"));
            };
            let size = image.size();
            let groups = size.map(|s| s.div_ceil(8));
            match role {
                _ if resolves && wanted.neutral > 0.0 => {
                    self.run_passes(list, &image, image.slot, None, Given::new([wanted.neutral, 0.0], size), &[(Part::Neutral, groups, 1)]);
                }
                Role::Resolves | Role::ResolvesFurther => {
                    let Some(depth) = self.read_by(1, &roots, plan, |s| s.shows_depth(false) && s.size() == size) else {
                        return self.r.why("light estimate: no depth of the picture's size where the engine resolves its light");
                    };
                    if let Some(What::Texture { desc, .. }) = resources::what(depth.object) {
                        let noted = Colours { object: depth.object, shape: desc, id: depth.tex.id, words: depth.words, frame: self.r.space.frames() };
                        *self.r.estimate.depth.lock().unwrap_or_else(|e| e.into_inner()) = Some(noted);
                    }
                    // (With their rays answered the engine has made the light itself.)
                    let now = self.r.space.frames();
                    let last = self.r.estimate.answered.load(Relaxed);
                    self.r.estimate.resolved.store(now, Relaxed);
                    let answered = wanted.probes && makes_its_own(last, now);
                    if answered && last != now {
                        self.r.why("light estimate: the engine's light stayed in a frame whose rays were not answered before it");
                    }
                    let parts = &behind_the_light(groups, answered);
                    let camera = if wanted.probes { self.camera(pipe, &CAMERA) } else { None };
                    if camera.is_none() && wanted.probes {
                        self.r.why("light estimate: no camera where the engine resolves its light");
                    }
                    self.run_passes(list, &image, depth.slot, None, Given { camera, forgets: !wanted.probes, ..Given::new([wanted.share, 0.0], size) }, parts);
                }
                Role::Keeps => {
                    let parts = [(Part::Keep, [64, 36], 1), (Part::Mean, [1, 1], 1), (Part::Remember, [32, 1], 1), (Part::Surround, [32, 1], 1)];
                    let parts = if wanted.probes { &parts[..] } else { &parts[..2] };
                    self.run_passes(list, &image, image.slot, None, Given::new([wanted.share, 0.0], size), parts);
                }
                Role::Air | Role::Transparent => {
                    let most = if role == Role::Air { wanted.air } else { 1.0 };
                    let deep = image.tex.title.depth.div_ceil(2);
                    self.run_passes(list, &image, image.slot, None, Given::new([wanted.share, most], size), &[(Part::Air, groups, deep)]);
                }
                _ => {
                    // (Its picture is half the scene's.)
                    let twice = |s: &Seen| s.shows_depth(true) && (0..2).all(|i| s.size()[i].abs_diff(2 * size[i]) <= 1);
                    let rays = if wanted.probes { self.seen(1, &roots, RAYS).filter(|r| r.shows_words() && r.size() == size) } else { None };
                    let parts = behind_reflections(groups);
                    // The depth among the program's own textures is that of water and glass, and empty where there are none: for all else it is
                    // the one the light was last resolved by, which is drawn by now.
                    if wanted.probes
                        && ctx!(self, pipe.values().1, u32) == OPAQUE
                        && let Some(d) = self.depth_of_scene(size)
                    {
                        let whole = [d.tex.title.width as u32, d.tex.title.height];
                        let camera = self.camera(pipe, &CAMERA_OF_MISSES);
                        self.tracker.visit(&d.tex, Range::whole(&d.tex));
                        self.tracker.memory();
                        self.tracker.emit(list);
                        self.run_passes(list, &image, d.slot, rays.as_ref(), Given { camera, ..Given::new([wanted.reflections, 0.0], whole) }, &parts);
                        self.tracker.after_visit(&d.tex, Range::whole(&d.tex));
                        self.say_once(role, size, wanted.share);
                        return;
                    }
                    let depth = match self.seen(1, &roots, DEPTH_OF_MISSES).filter(&twice) {
                        None => self.read_by(1, &roots, plan, twice),
                        there => there,
                    };
                    match depth {
                        Some(depth) => {
                            self.run_passes(list, &image, depth.slot, rays.as_ref(), Given::new([wanted.reflections, 0.0], depth.size()), &parts);
                        }
                        None => self.run_passes(list, &image, image.slot, None, Given::new([wanted.reflections, 0.0], size), &[(Part::Bound, groups, 1)]),
                    }
                }
            }
            self.say_once(role, size, wanted.share);
        }
    }

    /// The light the engine measured is no less than the light around.
    unsafe fn light_measured(&mut self, list: &ID3D12GraphicsCommandList7, pipe: Pipe, roots: &Roots, share: f32) {
        // SAFETY: the caller's: the engine's program wrote these bytes just now.
        unsafe {
            let (param, entry) = written(Role::Measures);
            let Some(i) = roots.table_at(param) else { return };
            let record = self.cell(1, i, entry).record;
            let Some((address, bytes)) = (record != 0).then(|| self.r.views.bytes_shown(record)).flatten() else {
                return self.r.why("light estimate: no bytes where the engine measures light");
            };
            let count = ctx!(self, pipe.values().1, u32).min(u32::try_from(bytes / MEASURED).unwrap_or(u32::MAX));
            let at = self.r.space.va(address);
            let Some(p) = self.passes().filter(|_| count != 0 && at != 0) else { return };
            let words = Given { count, ..Given::new([share * MEASURED_TIMES, 0.0], [0; 2]) }.words();
            barrier(list, true);
            list.SetComputeRootSignature(&p.signature);
            list.SetComputeRoot32BitConstants(0, words.len() as u32, words.as_ptr().cast(), 0);
            list.SetComputeRootUnorderedAccessView(3, p.cells.GetGPUVirtualAddress());
            list.SetComputeRootUnorderedAccessView(4, at);
            list.SetPipelineState(&p.parts[Part::Measured as usize]);
            list.Dispatch(count.div_ceil(32), 1, 1);
            barrier(list, false);
            self.forget_state(1);
            self.say_once(Role::Measures, [count, 1], share);
        }
    }

    /// Behind the program that gives rays of the engine's probes that found nothing the sky's light: that of what was seen where they go.
    ///
    /// # Safety
    /// As [`Self::follow`].
    unsafe fn answer_rays(&mut self, list: &ID3D12GraphicsCommandList7, pipe: Pipe, roots: &Roots, share: f32) {
        // SAFETY: the caller's: the engine's program read and wrote all this just now, but for the camera and the constants, which are read here.
        unsafe {
            let Some(camera) = self.camera(pipe, &CAMERA_OF_PROBES) else { return self.r.why("light estimate: no camera where the engine's probes miss") };
            let noted = *self.r.estimate.depth.lock().unwrap_or_else(|e| e.into_inner());
            let Some(scene) = noted.and_then(|d| self.r.textures.get(d.object).filter(|t| t.id == d.id)) else { return };
            let mut shown = |(param, entry): Place| {
                let record = self.cell(1, roots.table_at(param)?, entry).record;
                let (address, bytes) = (record != 0).then(|| self.r.views.bytes_shown(record)).flatten()?;
                Some((address, bytes, self.r.space.va(address))).filter(|s| s.2 != 0)
            };
            let ((constants, word), mut stride) = (LISTS_OF_PROBES, [0u8; 4]);
            let (of, light, read) = (shown(constants), shown(LIGHT_OF_RAYS), READ_OF_PROBES.map(&mut shown));
            let of = of.filter(|s| s.1 >= word + 4 && self.r.space.read(s.0 + word, stride.as_mut_ptr(), 4));
            let (Some(_), Some(light), [Some(a), Some(b), Some(c), Some(d), Some(e), Some(f)]) = (of, light, read) else {
                return self.r.why("light estimate: not the buffers it knows where the engine's probes miss");
            };
            let which = u32::from_le_bytes(stride).wrapping_mul(ctx!(self, pipe.values().1, u32));
            let Some(p) = self.passes().filter(|_| u64::from(which) * 2 + 2 <= a.1) else { return };
            let size = [scene.title.width as u32, scene.title.height];
            let given = Given { count: which, camera: Some(camera), ..Given::new([share, 0.0], size) };
            // (As many as there may be; those past the list's end do nothing.)
            p.answer(list, &given, [a, b, c, d, e, f, light].map(|s| s.2), (light.1 / 4) as u32);
            self.forget_state(1);
            let now = self.r.space.frames();
            self.r.estimate.answered.store(now, Relaxed);
            if self.r.estimate.resolved.load(Relaxed) == now {
                self.r.why("light estimate: the rays of a frame were answered in a list recorded after the one that resolves its light");
            }
            self.say_once(Role::Probes, size, share);
        }
    }

    /// Behind the draw that makes the mask of a mirror's view: which texture its colours are.
    ///
    /// # Safety
    /// As [`Self::follow`], for a draw.
    pub(super) unsafe fn note_mirror(&mut self, plan: &Plan) {
        // SAFETY: the caller's.
        unsafe {
            let Some(roots) = Pipe::Graphics.roots(self.ctx) else { return };
            let colours = self.read_by(0, &roots, plan, |s| matches!(pc_format(s.tex.title.format), 27..=29));
            let Some(c) = colours else { return self.r.why("mirror light: a mask without colours") };
            let Some(What::Texture { desc, .. }) = resources::what(c.object) else { return };
            let noted = Colours { object: c.object, shape: desc, id: c.tex.id, words: c.words, frame: self.r.space.frames() };
            *self.r.estimate.colours.lock().unwrap_or_else(|e| e.into_inner()) = Some(noted);
        }
    }

    /// Before the sky is drawn into a mirror's view, which is lit by then: the light around on its colours, within the sky's viewport and scissor.
    /// Whether something was recorded: the engine's targets, state and arguments have to be set again.
    ///
    /// # Safety
    /// Behind [`Recorder::bind_targets`] and [`Recorder::fixed_state`] for the sky's draw.
    pub(super) unsafe fn light_mirror(&mut self, list: &ID3D12GraphicsCommandList7) -> bool {
        let wanted = Wanted::now();
        if !wanted.follows(Role::MirrorSky) {
            return false;
        }
        let r = self.shared();
        let noted = *r.estimate.colours.lock().unwrap_or_else(|e| e.into_inner());
        let Some(c) = noted.filter(|c| c.frame == r.space.frames()) else {
            r.why("mirror light: no colours of the view in this frame");
            return false;
        };
        let Some(from) = r.textures.get(c.object).filter(|t| t.id == c.id) else { return false };
        let view = ctx!(self, at::TARGETS, usize);
        if view == 0 {
            return false;
        }
        // SAFETY: the target the engine has bound.
        let Ok((to, target)) = (unsafe { self.targets.get(&r.textures, view, false) }) else { return false };
        let (handle, format) = (target.at, target.format());
        let decode = match from.view(c.words.as_ref(), false).map(|(w, _)| w[0]) {
            Some(28) => 1.0f32,
            Some(29) => 0.0,
            _ => return false,
        };
        let flat = |t: &Tex| t.title.samples == 1 && !t.title.volume();
        if to.id == from.id || (to.title.width, to.title.height) != (from.title.width, from.title.height) || !flat(&to) || !flat(&from) {
            r.why("mirror light: the lit picture and the colours do not match");
            return false;
        }
        let Some((p, pipeline)) = self.passes().and_then(|p| Some((p, p.mirror(&r.device, format)?))) else { return false };
        let slot = self.ring_slots(1);
        r.views.own(slot, c.object, &c.shape, c.words.as_ref(), false);
        self.tracker.visit(&from, Range::whole(&from));
        self.tracker.memory();
        self.tracker.emit(list);
        let mut words = Given::new([wanted.share * wanted.mirror, 0.0], [0; 2]).words();
        words[5] = decode.to_bits();
        // SAFETY: an open list with the views' heap; the colours are at home, the target is one; buffers and programs that live as long as the renderer.
        unsafe {
            list.SetGraphicsRootSignature(&p.signature);
            list.SetPipelineState(&pipeline);
            list.SetGraphicsRoot32BitConstants(0, words.len() as u32, words.as_ptr().cast(), 0);
            list.SetGraphicsRootDescriptorTable(1, r.views.card(slot));
            list.SetGraphicsRootUnorderedAccessView(3, p.cells.GetGPUVirtualAddress());
            list.SetGraphicsRootUnorderedAccessView(4, p.points.GetGPUVirtualAddress());
            list.OMSetRenderTargets(1, Some(&handle), false, None);
            list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            list.DrawInstanced(3, 1, 0, 0);
        }
        self.tracker.after_visit(&from, Range::whole(&from));
        self.targets_of = None;
        self.fixed.topology = None;
        self.forget_state(0);
        self.say_once(Role::MirrorSky, [to.title.width as u32, to.title.height], wanted.share * wanted.mirror);
        true
    }
}

#[cfg(test)]
#[path = "estimate_light_tests.rs"]
mod light_tests;
