//! The title's graphics settings the layer offers the player (the
//! settings file and the menu over the game, `clancy_hle::settings`):
//! where each lies in the title's settings block, its type, the values
//! offered, and when a change reaches the picture.
//!
//! The block (0x6F8 bytes) is the one `frame_settings_mgr_apply` takes
//! and makes current: a profile part at +0x10 and the system part at
//! +0x450, whose graphics part is at +0x460, its advanced graphics part
//! at +0x4E0 and its video part at +0x628. Offsets here are of the
//! block, as read in the title's code.

/// The size of a settings block.
pub const BLOCK_SIZE: usize = 0x6F8;

/// How a field is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// One byte, 0 or 1.
    Bool,
    U32,
    I32,
    F32,
}

/// A filter of the finished picture (`render/filters` of the engine's crate).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    Cine,
    Saturation,
    Contrast,
    TintHue,
    TintStrength,
    TwoStrip,
    Split,
    ShadowHue,
    LightHue,
    NeutralGreys,
    Clarity,
    Sharpness,
    Grain,
    Vignette,
}

impl Filter {
    /// What it is by itself.
    pub const fn usual(self) -> &'static str {
        match self {
            Filter::Saturation | Filter::Contrast => "1.0",
            Filter::TintHue | Filter::LightHue => "orange",
            Filter::ShadowHue => "teal",
            _ => "off",
        }
    }
}

/// What an option sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// A field of the title's settings block, at this offset.
    Field { at: usize, kind: Kind },
    /// The render size while an upscaler of ours answers the title's, as
    /// a part of the output size (`apps/clancy` `fsr_render_size`).
    UpscalerScale,
    /// The driver's low latency mode (`clancy_gpu::reflex`): 0 off, 1 on,
    /// 2 on with boost.
    Reflex,
    /// The low latency mode of AMD's driver, "Anti-Lag 2".
    AntiLag,
    /// Native experimental Frame Warp & Async Reprojection (`clancy_gpu::framewarp`):
    /// 0 off (default), 1 auto (NVIDIA Reflex 2 / Native), 2 nvidia, 3 native, 4 async.
    FrameWarp,
    /// How far that turns a picture at the most, in degrees.
    FrameWarpReach,
    /// What answers the title's upscaler (`clancy_gpu::dlss`): 0 the
    /// title's own, 1 DLSS, 2 FSR.
    Upscaler,
    /// The upscaled picture's sharpening (`clancy_gpu::sharpen`): 0 off
    /// to 1.
    Sharpening,
    /// How much brighter or darker the finished picture is under the interface, in EV: -2 to 2.
    Exposure,
    /// How warm the finished picture is under the interface: -1 (blue) to 1 (yellow).
    Warmth,
    /// Where the radar lies on a picture wider than the interface: 0 in the interface's corner, 1 in the picture's.
    HudPlacement,
    /// How large the radar is: 0.5 to 1.5 of its usual size.
    HudScale,
    /// Memory of the card's the processor writes, from NVIDIA's driver where Windows has none: 0 off, 1 on.
    NvapiCvv,
    /// Which sharpening filter runs on DLSS output (`clancy_gpu::sharpen`):
    /// 0 AMD RCAS (default), 1 AMD CAS.
    Sharpener,
    /// DLSS Ray Reconstruction: 0 off, 1 on.
    RayReconstruction,
    /// DLSS's model, as NGX's number for it (11 K, 13 M); not chosen: M, and K at the full size.
    DlssPreset,
    /// Ray Reconstruction's (4 D, 5 E); not chosen: the library's own choice.
    RrPreset,
    /// The raw forms of the programs behind the reflections, for Ray Reconstruction: 0 off, 1 on.
    RrRaw,
    /// The player's own build of FSR 4's upscaler in the place of AMD's: 0 off, 1 on.
    Fsr4Int8,
    /// Which of FSR 4's models runs: 1 INT8, 2 INT8 for RX 6000, 3 Lite; AMD's own pick else.
    Fsr4Model,
    /// AMD FSR Ray Regeneration before FSR upscales (`render::rayregen`): 0 off, 1 on.
    FsrRayRegen,
    /// A filter of the finished picture.
    Filter(Filter),
    /// The pause menu and the map at 60 frames a second under a lower limit: 0 off, 1 on.
    FastMenus,
    /// Fewer points that flash in reflections: 0 off, 1 on.
    ReflectionSparkles,
    /// Reflections for every pixel: 0 off, 1 on.
    FullReflections,
    /// DLSS 5 neural rendering on the finished picture
    /// (`clancy_gpu::dlss::nr`, experimental): 0 off, 1 on.
    NeuralRendering,
    /// The size its model works at, each side as a part of the picture's
    /// (`clancy_gpu::dlss::nr::ask_scale`): 1, 0.75 or 0.5.
    NeuralRenderingScale,
    /// The pictures frame generation makes to each of the title's frames
    /// (`clancy_gpu::dlssfg`): 0 none, 1 to 5.
    FrameGeneration,
    /// What generates them (`clancy_gpu::dlssfg`): 1 DLSS, 2 FSR.
    FrameGenerator,
    /// Fewer of the title's frames where the finished ones, generated ones too, would be more than the screen shows: 0 off, 1 on.
    UnderScreen,
    /// Textures loaded for the screen's size and at every speed: 0 as the engine does it, 1 so.
    SharperTextures,
    /// The levels below the title's choice every streamed texture is asked
    /// for (`clancy_gpu::cardmem` `ask_texture_drop`): 0 to 2.
    TextureDetail,
    /// The title's first-person camera: 0 off, 1 on.
    FirstPerson,
    /// Horizontal field of view in whole degrees at 16:9 for one view ([`Fov`]). Default leaves the camera alone.
    Fov(Fov),
    /// One of the title's screen effects ([`ScreenEffect`]): 0 left out, 1 kept (the
    /// title's own look).
    ScreenEffect(ScreenEffect),
    /// How much of the darker screen edges and of the overlay there is, 0 to 1. Default (or less than 0) leaves it to their own options.
    Darkening,
    /// Something of the light ([`Light`]).
    Light(Light),
    /// What is added to the texture level of every sampler of surfaces: levels, or one of [`MIP_AUTO`] and [`MIP_AUTO_SOFT`].
    MipBias,
    /// Which weathers come: 0 as the title has it, 1 with rain that falls, 2 every type in turn.
    WeatherLook,
    /// A size, two u32 fields of the title's settings block: the width at
    /// `width_at`, the height at `height_at`. Its choices' values are
    /// [`size`]'s.
    OutputSize { width_at: usize, height_at: usize },
    /// How the presentation window is shown (`clancy_gpu::ask_display_mode`):
    /// 0 windowed, 1 borderless fullscreen (default; Alt+Enter toggles).
    DisplayMode,
    /// HDR10 output (`clancy_gpu::hdr::ask_hdr`): 0 off (SDR), 1 on (HDR10).
    Hdr,
    /// Composite draw distance scale (`object_detail_distance`, `grass_lod`, and inverse
    /// `small_cull_threshold` for `< 100%`) applied dynamically to un-overridden fields.
    DrawScale,
    /// Live ambient & scenario pedestrian crowd density multiplier (`clancy_hle::population`).
    CrowdDensity,
    /// Live road & parked vehicle traffic density multiplier (`clancy_hle::population`).
    TrafficDensity,
    /// How far cars keep their detail (`crate::engine::car_detail` of `clancy-native-pc`), as a share of the title's own: 0.1 to 1.5.
    CarDetailDistance,
    /// F9 performance overlay size relative to the monitor's text scale.
    PanelScale,
    /// Which top corner the F9 performance overlay sits in
    /// (`clancy_gpu::overlay::ask_panel_side`): 0 left, 1 right.
    PanelSide,
    /// Something of the PC program's own, around the title ([`Ours`]).
    Ours(Ours),
}

/// What the PC program does for the player around the title: rows of Clancy's F1 menu, under Clancy's keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ours {
    /// The card to draw with, by its place in the list of them (1 to 4).
    Adapter,
    /// The screen the window opens on, by its place in the list of them (1 to 4).
    Monitor,
    /// Every frame of the world stays for so many refreshes of the screen: 0 off, -1 as few as it keeps up with.
    Pace,
    /// The window's title bar: 0 bright, 1 dark, 2 as Windows has it.
    DarkTitle,
    /// The screen stays on, and the PC awake.
    KeepAwake,
    /// Paused and untouched for so many seconds, the game goes at a few frames a second (0: never).
    PauseIdle,
    /// The title's render and recording threads stand as high as its job threads.
    RecordSide,
    /// Films before the world: 0 all play, 1 the first of a run is left out, 2 those that begin again as well.
    SkipIntro,
    /// The start screen is answered for the player.
    SkipStart,
    /// Where pictures of the screen go: 0 the player's data, 1 Windows' Pictures, 2 Videos/Captures.
    ScreenshotFolder,
    /// How loud what the reverbs give is.
    SpeakerVolume,
    /// Another shape for the picture of 2560x1440: 0 none, else its place among them.
    AspectRatio,
    /// The title makes so much larger a picture than the window is for, each way.
    Supersampling,
    /// The picture fills the window whatever its shape is.
    Stretch,
    /// Black beside the menus that stop the game, on a picture wider than they are.
    PauseBars,
    /// The title's bars above and below its scenes.
    CutsceneBars,
    /// Threads that compile pipelines before play (0: all but two).
    PreloadWorkers,
}

impl Target {
    /// The text of what the layer does with one of its own options left
    /// at default; `None` for a field of the title's, whose default is the
    /// title's value.
    pub const fn layer_default(self) -> Option<&'static str> {
        match self {
            Target::Field { .. } | Target::OutputSize { .. } => None,
            Target::Upscaler => Some("DLSS where the card has it, else FSR"),
            Target::UpscalerScale => Some("quality"),
            Target::Sharpening => Some("0.2"),
            Target::Exposure => Some("0.0 EV"),
            Target::Warmth => Some("0%"),
            Target::HudPlacement => Some("centered"),
            Target::HudScale => Some("100%"),
            Target::RayReconstruction | Target::Fsr4Int8 => Some("off"),
            Target::Fsr4Model => Some("AMD's own pick"),
            Target::FullReflections | Target::ReflectionSparkles | Target::FastMenus | Target::FsrRayRegen => Some("off"),
            Target::Filter(of) => Some(of.usual()),
            Target::DlssPreset => Some("m, k at native"),
            Target::RrPreset => Some("auto"),
            Target::RrRaw => Some("off"),
            Target::NeuralRendering => Some("off"),
            Target::NeuralRenderingScale => Some("100%"),
            Target::Sharpener => Some("rcas"),
            Target::Reflex | Target::AntiLag => Some("on"),
            Target::FrameWarp => Some("off"),
            Target::FrameWarpReach => Some("1.9°"),
            Target::NvapiCvv => Some("off"),
            Target::FrameGeneration => Some("off"),
            // (No other generator is in this program.)
            Target::FrameGenerator => Some("dlss"),
            Target::UnderScreen | Target::SharperTextures => Some("off"),
            Target::TextureDetail => Some("full"),
            Target::FirstPerson => Some("off"),
            // (In a vehicle through the eyes: the angle on foot, as when there was one angle for both.)
            Target::Fov(Fov::FirstInVehicle) => Some("as on foot"),
            Target::Fov(_) => Some("game"),
            Target::ScreenEffect(_) => Some("on"),
            Target::Darkening => Some("custom"),
            Target::Light(of) => Some(of.usual()),
            Target::MipBias => Some("off"),
            Target::WeatherLook => Some("game"),
            Target::DisplayMode => Some("borderless"),
            Target::Hdr => Some("off"),
            Target::DrawScale | Target::CrowdDensity | Target::TrafficDensity | Target::CarDetailDistance | Target::PanelScale => Some("100%"),
            Target::PanelSide => Some("left"),
            Target::Ours(ours) => Some(ours.usual()),
        }
    }

    /// Whether it sets fields of the title's settings block (else it is one
    /// of the layer's own options).
    pub const fn in_block(self) -> bool {
        match self {
            Target::Field { .. } | Target::OutputSize { .. } | Target::DrawScale => true,
            Target::UpscalerScale
            | Target::Reflex
            | Target::AntiLag
            | Target::FrameWarp
            | Target::FrameWarpReach
            | Target::Upscaler
            | Target::Sharpening
            | Target::Exposure
            | Target::Warmth
            | Target::HudPlacement
            | Target::HudScale
            | Target::NvapiCvv
            | Target::Sharpener
            | Target::RayReconstruction
            | Target::DlssPreset
            | Target::RrPreset
            | Target::RrRaw
            | Target::Fsr4Int8
            | Target::Fsr4Model
            | Target::FsrRayRegen
            | Target::FullReflections
            | Target::FastMenus
            | Target::ReflectionSparkles
            | Target::Filter(_)
            | Target::NeuralRendering
            | Target::NeuralRenderingScale
            | Target::FrameGeneration
            | Target::FrameGenerator
            | Target::UnderScreen
            | Target::SharperTextures
            | Target::TextureDetail
            | Target::FirstPerson
            | Target::Fov(_)
            | Target::ScreenEffect(_)
            | Target::Darkening
            | Target::Light(_)
            | Target::MipBias
            | Target::WeatherLook
            | Target::DisplayMode
            | Target::Hdr
            | Target::CrowdDensity
            | Target::TrafficDensity
            | Target::CarDetailDistance
            | Target::PanelScale
            | Target::PanelSide
            | Target::Ours(_) => false,
        }
    }
}

impl Ours {
    /// What it is if nothing is chosen.
    pub const fn usual(self) -> &'static str {
        match self {
            Ours::Adapter => "Windows' choice",
            Ours::Monitor => "Windows' main one",
            Ours::DarkTitle => "auto",
            Ours::KeepAwake | Ours::PauseBars | Ours::CutsceneBars => "on",
            Ours::AspectRatio => "16:9",
            Ours::PreloadWorkers => "auto",
            Ours::ScreenshotFolder => "clancy",
            Ours::SpeakerVolume => "100%",
            Ours::Pace | Ours::PauseIdle | Ours::RecordSide | Ours::SkipIntro | Ours::SkipStart | Ours::Supersampling | Ours::Stretch => "off",
        }
    }
}

/// The view a field of view is for ([`Target::Fov`]): through the eyes or from behind, on foot or in a vehicle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fov {
    FirstOnFoot,
    FirstInVehicle,
    ThirdOnFoot,
    ThirdInVehicle,
}

impl Fov {
    pub const ALL: [Fov; 4] = [Fov::FirstOnFoot, Fov::FirstInVehicle, Fov::ThirdOnFoot, Fov::ThirdInVehicle];
}

/// One of the title's screen effects the layer can leave out ([`Target::ScreenEffect`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenEffect {
    /// Depth of field: the circle of confusion made 0 (`clancy_gpu::shader_cache`).
    DepthOfField,
    /// The vignette of the final composite (`clancy_gpu::shader_cache`).
    Vignette,
    /// The darker vignette when aiming or moving fast (`apps/clancy` `hooks::aim_vignette`).
    AimVignette,
    /// The screen gradient behind the dark screen edges, in the composite and the
    /// local-exposure grid (`clancy_gpu::shader_cache`).
    DarkEdges,
    /// Heat-haze shimmer distortion in `PS_EarlyComposite_HeatHaze_*` and
    /// `CS_*ApplyDiffusionInScattering_HeatHaze` (`clancy_gpu::shader_cache`).
    HeatHaze,
    /// The texture the composite blends over the whole screen.
    Overlay,
    /// The flares of the sun and of lamps in the lens.
    LensFlare,
    /// The noise over the picture.
    Grain,
}

/// What an option of [`Target::Light`] is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Light {
    /// Whether rays find anything: 0 off, 1 by the card's ray tracing cores, 2 "software": off as well, with reflections estimated as the light is.
    Rays,
    /// How structures for rays are built, whether the triangles they hit are there, and when structures are made smaller: one way each.
    RaysBuild,
    RaysTriangles,
    RaysCompaction,
    /// The passes for shadows of far lights by rays: 0 left out, 1 run.
    DistantShadows,
    /// The light in the water's volume: 0 left out, 1 run.
    Water,
    /// The passes for the heap's defragmentation and the shimmering air: 0 left out, 1 run.
    Passes,
    /// Dark parts of the finished picture are made lighter by so much, 0 to 0.3.
    ShadowLift,
    /// Without rays: how much of the light estimated for walls and floors there is; the same light everywhere in its place, how bright; how much of
    /// it is in reflections; the most the air scatters of it, and how much of it mirrors show, as multiples. 0: none (of the air: no limit).
    Estimate,
    Neutral,
    Reflections,
    Air,
    Mirror,
    /// Whether rays of its probes and reflections get the light last seen where they go: 0 off (the estimate is put over the picture), 1 on.
    Probes,
}

impl Light {
    const fn usual(self) -> &'static str {
        match self {
            Light::Rays => "hardware",
            Light::RaysBuild => "card",
            Light::RaysTriangles | Light::DistantShadows | Light::Water | Light::Probes => "on",
            Light::RaysCompaction => "title",
            Light::Passes => "run",
            Light::ShadowLift | Light::Neutral | Light::Reflections => "off",
            Light::Estimate => "0.8",
            Light::Air | Light::Mirror => "1",
        }
    }
}

/// [`Target::MipBias`]: by how much smaller than the output the scene is drawn for the upscaler, less one level; and without that level.
pub const MIP_AUTO: f64 = 100.0;
pub const MIP_AUTO_SOFT: f64 = 101.0;
/// The same: nothing, not even what the engine itself adds for its upscaler ("off" leaves that as it is).
pub const MIP_NONE: f64 = 102.0;

/// A size as one number, a [`Choice`]'s value for [`Target::OutputSize`]:
/// width x 65536 + height. Both sides are below 65536, so the number is
/// below 2^32 and an f64 holds it exactly; [`size_of`] gives the two back.
pub const fn size(width: u32, height: u32) -> f64 {
    (width as u64 * 65536 + height as u64) as f64
}

/// The width and the height of a number made by [`size`].
pub fn size_of(v: f64) -> (u32, u32) {
    let n = v as u64;
    ((n >> 16) as u32, (n & 0xFFFF) as u32)
}

/// The output sizes in the title's own fixed mode list (all 16:9). Any
/// other size of the Resolution option needs `clancy-ultrawide`'s
/// any-resolution patches to be shown at that size.
pub const TITLE_SIZES: [(u32, u32); 5] = [
    (3840, 2160),
    (2560, 1440),
    (1920, 1080),
    (1664, 936),
    (1280, 720),
];

/// Whether the title lists `(width, height)` itself ([`TITLE_SIZES`]).
pub fn title_lists(width: u32, height: u32) -> bool {
    TITLE_SIZES.contains(&(width, height))
}

/// The largest the title's UI plane (its second set of back buffers) gets
/// for a `width` x `height` output, for the back-buffer budget: 3840x2160
/// for the sizes it lists; for any other, the size `clancy-ultrawide` lays
/// the UI out at with default HUD scale, including the pause map adjustment
/// at native scale. On Series S the patches set the plane's target to this
/// size while `clancy_hle` keeps `uiResolution` at 3840x2160.
pub fn ui_plane(width: u32, height: u32) -> (u32, u32) {
    if width == 0 || height == 0 || title_lists(width, height) {
        return (3840, 2160);
    }
    let (w, h) = (f64::from(width), f64::from(height));
    let mut k = (2160.0 / h)
        .max(3840.0 / w)
        .max(1.0)
        .min(16384.0 / w.max(h));
    if (k - 1.0).abs() <= 1e-3 {
        if u64::from(width) * 9 == u64::from(height) * 16 {
            return (width, height);
        }
        k = 1.01;
    }
    ((w * k).round() as u32, (h * k).round() as u32)
}

/// The size a `CLANCY_RESOLUTION`-style text names, if it is one of the
/// Resolution option's choices (case ignored, e.g. `2560x1600`).
pub fn output_choice(text: &str) -> Option<(u32, u32)> {
    let def = SETTINGS
        .iter()
        .find(|s| matches!(s.target, Target::OutputSize { .. }))?;
    def.choices
        .iter()
        .find(|c| c.text.eq_ignore_ascii_case(text.trim()))
        .map(|c| size_of(c.value))
}

/// When a changed value reaches the game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    /// While it runs: the title does not list the field among those
    /// whose change needs a restart (`frame_settings_needs_restart_cmp`),
    /// and the change goes the way the title's own changes go (its
    /// settings manager's set, then its commit at the manager's update).
    Now,
    /// While it runs, by the title's frame reset: the title lists the
    /// field among those whose change it keeps apart
    /// (`frame_settings_needs_restart_cmp`). Its settings manager's set
    /// puts such a change into its restart-pending block and asks for a
    /// frame reset; at the next frame boundary the render thread commits
    /// the block, gives the alias pool back, runs the 48 callbacks that
    /// make the targets, pools and passes again from the current
    /// settings, and builds the pool anew (the frame reset).
    /// The change goes to the same set as one that takes
    /// effect at once.
    Reset,
    /// At the next start, for the reason given.
    Start(&'static str),
}

/// The page of the menu and the section of the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    /// Fields whose effect was read in the title's code, and the layer's
    /// own option.
    Picture,
    /// Fields the title reads whose effect on this host is not known.
    Untested,
}

/// One value offered: its text in the file and the menu, and the number
/// stored (as the field's kind; for one of the layer's own options, as its
/// [`Target`] says).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Choice {
    pub text: &'static str,
    pub value: f64,
}

/// One option of the file and the menu.
#[derive(Debug, Clone, Copy)]
pub struct Setting {
    /// The file's key (ours, not the title's); the option's name in the log.
    pub key: &'static str,
    pub page: Page,
    pub label: &'static str,
    /// What it does, in one line.
    pub about: &'static str,
    pub target: Target,
    pub choices: &'static [Choice],
    pub when: When,
    /// An environment variable that sets the same thing and wins over
    /// the file.
    pub env: Option<&'static str>,
}

impl Setting {
    /// Parsed and preserved in settings.ini, never listed by either settings UI.
    pub const fn ini_only(&self) -> bool {
        false
    }


    /// Whether the option is settled at the launch, by its environment
    /// variable or the file: the output size.
    pub const fn at_launch(&self) -> bool {
        matches!(self.target, Target::OutputSize { .. })
    }
}

/// An option settled at the launch has a variable to be given by.
const _: () = {
    let mut i = 0;
    while i < SETTINGS.len() {
        assert!(!SETTINGS[i].at_launch() || SETTINGS[i].env.is_some());
        i += 1;
    }
};

const fn c(text: &'static str, value: f64) -> Choice {
    Choice { text, value }
}

// Keep the INI text and the slider's numeric steps identical.
macro_rules! degrees {
    ($($angle:literal),+ $(,)?) => {
        &[$(c(stringify!($angle), $angle as f64)),+]
    };
    // (The game's own angle as a choice of its own, before the degrees.)
    (game; $($angle:literal),+ $(,)?) => {
        &[c("game", 0.0), $(c(stringify!($angle), $angle as f64)),+]
    };
}

const SWITCH: &[Choice] = &[c("off", 0.0), c("on", 1.0)];
/// The angles a field of view can be set to, in horizontal degrees at 16:9.
const FOV_DEGREES: &[Choice] = degrees![
    70, 71, 72, 73, 74, 75, 76, 77, 78, 79,
    80, 81, 82, 83, 84, 85, 86, 87, 88, 89,
    90, 91, 92, 93, 94, 95, 96, 97, 98, 99,
    100, 101, 102, 103, 104, 105, 106, 107, 108, 109,
    110, 111, 112, 113, 114, 115, 116, 117, 118, 119, 120,
];
/// The same with the game's own angle as a choice, for a view whose default is another view's angle.
const FOV_DEGREES_OR_GAME: &[Choice] = degrees![game;
    70, 71, 72, 73, 74, 75, 76, 77, 78, 79,
    80, 81, 82, 83, 84, 85, 86, 87, 88, 89,
    90, 91, 92, 93, 94, 95, 96, 97, 98, 99,
    100, 101, 102, 103, 104, 105, 106, 107, 108, 109,
    110, 111, 112, 113, 114, 115, 116, 117, 118, 119, 120,
];

/// The title's quality levels (its enum table 0x146D70D18 also has
/// Custom 4 and Special 5, which are not offered).
const QUALITY: &[Choice] = &[c("low", 0.0), c("medium", 1.0), c("high", 2.0), c("ultra", 3.0)];
const DRAW_SCALE: &[Choice] = &[
    c("20%", 0.20),
    c("30%", 0.30),
    c("40%", 0.40),
    c("50%", 0.50),
    c("60%", 0.60),
    c("70%", 0.70),
    c("80%", 0.80),
    c("90%", 0.90),
    c("100%", 1.0),
    c("125%", 1.25),
    c("150%", 1.50),
];
const PANEL_SCALES: &[Choice] = &[
    c("50%", 0.50),
    c("60%", 0.60),
    c("70%", 0.70),
    c("75%", 0.75),
    c("80%", 0.80),
    c("90%", 0.90),
    c("100%", 1.0),
    c("110%", 1.10),
    c("120%", 1.20),
    c("125%", 1.25),
    c("130%", 1.30),
    c("140%", 1.40),
    c("150%", 1.50),
    c("200%", 2.0),
    c("250%", 2.5),
];

const MIP_BIASES: &[Choice] = &[
    c("off", 0.0),
    c("auto", MIP_AUTO),
    c("auto-soft", MIP_AUTO_SOFT),
    c("0", MIP_NONE),
    c("-3", -3.0),
    c("-2.75", -2.75),
    c("-2.5", -2.5),
    c("-2.25", -2.25),
    c("-2", -2.0),
    c("-1.75", -1.75),
    c("-1.5", -1.5),
    c("-1.25", -1.25),
    c("-1", -1.0),
    c("-0.75", -0.75),
    c("-0.5", -0.5),
    c("-0.25", -0.25),
    c("0.25", 0.25),
    c("0.5", 0.5),
    c("0.75", 0.75),
    c("1", 1.0),
];

/// The F9 overlay's corner.
const PANEL_SIDES: &[Choice] = &[c("left", 0.0), c("right", 1.0)];

const CAR_DETAIL: &[Choice] = &[c("12.5%", 0.125), c("25%", 0.25), c("37.5%", 0.375), c("50%", 0.5), c("62.5%", 0.625), c("75%", 0.75), c("100%", 1.0), c("125%", 1.25), c("150%", 1.5)];

const DENSITY_SCALE: &[Choice] = &[
    c("0%", 0.0),
    c("10%", 0.10),
    c("25%", 0.25),
    c("40%", 0.40),
    c("50%", 0.50),
    c("65%", 0.65),
    c("75%", 0.75),
    c("85%", 0.85),
    c("100%", 1.0),
    c("125%", 1.25),
    c("150%", 1.50),
];

const fn field(at: usize, kind: Kind) -> Target {
    Target::Field { at, kind }
}

const fn untested(
    key: &'static str,
    label: &'static str,
    about: &'static str,
    at: usize,
    kind: Kind,
    choices: &'static [Choice],
    when: When,
) -> Setting {
    Setting { key, page: Page::Untested, label, about, target: field(at, kind), choices, when, env: None }
}

const fn ours(key: &'static str, label: &'static str, about: &'static str, what: Ours, choices: &'static [Choice], when: When, env: Option<&'static str>) -> Setting {
    Setting { key, page: Page::Picture, label, about, target: Target::Ours(what), choices, when, env }
}

/// Keys of options renamed so that the file's key spells the menu's label
/// (old key, current key). A settings file with an old key still loads: the
/// line is read, and saved again, under the current key.
pub const RENAMED_KEYS: &[(&str, &str)] = &[
    ("draw_scale", "draw_distance"),
    ("lod_scale", "object_detail_distance"),
    ("tex_lod_scale_global", "texture_distance_all"),
    ("tex_lod_scale_mat_high", "texture_distance_high_mat"),
    ("tex_lod_scale_mat_med", "texture_distance_medium_mat"),
    ("tex_lod_scale_mat_low", "texture_distance_low_mat"),
    ("tex_lod_scale_buildings", "texture_distance_buildings"),
    ("tex_lod_scale_objects", "texture_distance_objects"),
    ("tex_lod_scale_hd", "texture_distance_hd_models"),
    ("tex_lod_scale_orphan_hd", "texture_distance_lone_hd"),
    ("tex_lod_scale_lod", "texture_distance_distant"),
    ("tex_lod_scale_slod1", "texture_distance_far_1"),
    ("tex_lod_scale_slod2", "texture_distance_far_2"),
    ("tex_lod_scale_slod3", "texture_distance_far_3"),
    ("tex_lod_scale_slod4", "texture_distance_far_4"),
    ("max_tex_upgrades_per_frame", "texture_upgrades_a_frame"),
    ("decoration_resolution_shift", "decoration_texture_shift"),
    ("manual_mip_bias", "texture_level_bias"),
    ("ped_max_texture_quality", "people_texture_limit"),
    ("ped_prop_max_texture_quality", "people_props_texture_limit"),
    ("vehicle_max_texture_quality", "vehicle_texture_limit"),
    ("weapon_max_texture_quality", "weapon_texture_limit"),
];

/// The current key of a renamed option's old key; none for any other key.
pub fn renamed_key(key: &str) -> Option<&'static str> {
    RENAMED_KEYS.iter().find(|(old, _)| *old == key).map(|&(_, new)| new)
}

/// Keys other programs that share the file keep there, which this one has nothing for: they stay as they are, and nobody is warned of them.
/// (`language`: that of the menu, which ours keeps in a file of its own. `bind_` and `macro_`: buttons of the pad.)
pub fn anothers_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    ["language", "pipeline_cache_dir", "keep_graphics_pipelines"].contains(&key.as_str())
        || key.starts_with("bind_")
        || key.starts_with("macro_")
}

/// Values of options that only such a program has something for: here it is as if the option were at its default.
pub fn anothers_value(key: &str, value: &str) -> bool {
    let of: &[&str] = match key {
        "upscaler" => &["dittosr"],
        "frame_generator" => &["mvfg", "ditto"],
        _ => &[],
    };
    of.iter().any(|v| v.eq_ignore_ascii_case(value))
}

/// What a value of an earlier version is called today: Ray Reconstruction was a choice of the upscaler's, and is a row of its own beside DLSS now.
pub fn value_today<'a>(key: &str, value: &'a str) -> &'a str {
    match key {
        "upscaler" if value.eq_ignore_ascii_case("dlss-rr") => "dlss",
        // (The translating engine writes the gamma itself, 1.60 to 3.20; here it is the step.)
        "gamma" if value.contains('.') => gamma_step(value).unwrap_or(value),
        _ => value,
    }
}

/// The name of the step that makes this gamma.
fn gamma_step(value: &str) -> Option<&'static str> {
    let gamma = value.trim().parse::<f64>().ok().filter(|g| (1.6..=3.21).contains(g))?;
    let step = ((gamma - 1.6) / (0.8 / 15.0)).round();
    let of = SETTINGS.iter().find(|s| s.key == "gamma")?;
    of.choices.iter().find(|c| c.value == step).map(|c| c.text)
}

/// Every option, in the order of the file and the menu. Left out of the
/// title's graphics, advanced graphics and video parts: what the layer's
/// presentation decides on this host (adapter and output, the other
/// resolutions, refresh rate, the window, triple buffering) and the HDR
/// fields (the layer's swap chain is not an HDR one).
pub const SETTINGS: &[Setting] = &[
    Setting {
        key: "resolution",
        page: Page::Picture,
        label: "Resolution",
        about: "Output size the title renders at: its window, its back buffers and the targets sized from the output (the render size is a part of it). Sizes wider or less wide than 16:9 change the title's own list of them.",
        // video.resolutionFullscreen: frame_settings_fill_device_cfg copies
        // it into the device config and takes the mode of that size from
        // the title's own fixed list ([`TITLE_SIZES`]; one not in it
        // becomes a listed one there, while the frame resets take the
        // setting as it is). rdev_init makes the window and the back
        // buffers at the config's size, once; nothing makes the back
        // buffers again for a changed size. For unlisted sizes (16:10
        // and 3440x1440), `apps/clancy` starts `clancy-ultrawide`'s any-resolution
        // patches for them, which put the size in the list and give the
        // camera, the UI and the render pools its aspect.
        target: Target::OutputSize { width_at: 0x654, height_at: 0x658 },
        choices: &[
            c("5120x2160", size(5120, 2160)),
            c("5120x1440", size(5120, 1440)),
            c("3840x2400", size(3840, 2400)),
            c("3840x2160", size(3840, 2160)),
            c("3840x1600", size(3840, 1600)),
            c("3840x1080", size(3840, 1080)),
            c("3440x1440", size(3440, 1440)),
            c("2560x1600", size(2560, 1600)),
            c("2560x1440", size(2560, 1440)),
            c("2560x1080", size(2560, 1080)),
            c("1920x1200", size(1920, 1200)),
            c("1920x1080", size(1920, 1080)),
            c("1680x1050", size(1680, 1050)),
            c("1664x936", size(1664, 936)),
            c("1600x900", size(1600, 900)),
            c("1280x800", size(1280, 800)),
            c("1280x720", size(1280, 720)),
        ],
        when: When::Start("the title makes its window and back buffers at this size once, at start"),
        env: Some("CLANCY_RESOLUTION"),
    },
    Setting {
        key: "display_mode",
        page: Page::Picture,
        label: "Window mode",
        about: "Borderless: fills the whole monitor with Direct Flip and instant Alt+Tab (default). Windowed: standard movable window with a frame. Alt+Enter toggles while playing.",
        target: Target::DisplayMode,
        choices: &[c("borderless", 1.0), c("windowed", 0.0)],
        when: When::Now,
        env: Some("CLANCY_DISPLAY_MODE"),
    },
    Setting {
        key: "hdr",
        page: Page::Picture,
        label: "HDR10",
        about: "HDR10 output (BT.2020 PQ). Requires Windows HDR turned on for your display; falls back cleanly to SDR otherwise.",
        target: Target::Hdr,
        choices: &[c("off", 0.0), c("on", 1.0)],
        when: When::Start("the title queries HDR capability once at startup"),
        env: Some("CLANCY_HDR"),
    },
    Setting {
        key: "frame_rate",
        page: Page::Picture,
        label: "Frame-rate cap",
        about: "Frames a second the title aims for: the frame interval it asks for and the least step of its game clock.",
        // video.frameRateLimit: frame_settings_apply_display_q makes the
        // target interval and the game timer's least step from it at
        // every apply.
        target: field(0x660, Kind::U32),
        // (Up to 240 in the menu too, for frame generation's headroom; the launch's CLANCY_FRAME_RATE already took any value. Added after the
        // console's four, which keep their places. 116, 138, 158 and 224 are a little under what a monitor of 120, 144, 165 and 240 Hz shows: one
        // that follows the frames (G-Sync, FreeSync) tears above its own rate.)
        choices: &[c("20", 20.0), c("25", 25.0), c("30", 30.0), c("40", 40.0), c("50", 50.0), c("60", 60.0), c("116", 116.0), c("120", 120.0), c("138", 138.0), c("144", 144.0), c("158", 158.0), c("165", 165.0), c("224", 224.0), c("240", 240.0), c("unlimited", 1000.0)],
        when: When::Now,
        env: Some("CLANCY_FRAME_RATE"),
    },
    Setting {
        key: "menus_60",
        page: Page::Picture,
        label: "Menus at 60 FPS",
        about: "With a frame-rate cap under 60, the pause menu and the map run at up to 60 FPS all the same. Back in the game, your cap counts again.",
        target: Target::FastMenus,
        choices: SWITCH,
        when: When::Now,
        env: Some("CLANCY_MENUS_60"),
    },
    Setting {
        key: "upscaler",
        page: Page::Picture,
        label: "Upscaler",
        about: "Game Default (TAAU) uses the game's upscaler. At 1920x1080 it renders at 1280x720. Select DLSS, FSR or XeSS to change the render scale.",
        target: Target::Upscaler,
        choices: &[c("off", 0.0), c("dlss", 1.0), c("fsr", 2.0), c("xess", 4.0)],
        when: When::Reset,
        env: Some("CLANCY_UPSCALER"),
    },
    Setting {
        key: "upscaler_mode",
        page: Page::Picture,
        label: "Upscaler mode",
        about: "Native uses DLAA with DLSS. Series S supports up to 2560x1440 (experimental). At 1920x1080, Quality renders at 1280x720.",
        target: Target::UpscalerScale,
        choices: &[
            c("native", 1.0),
            c("ultra quality", 0.77),
            c("quality", 2.0 / 3.0),
            c("balanced", 0.58),
            c("performance", 0.5),
            c("ultra performance", 1.0 / 3.0),
        ],
        when: When::Reset,
        env: Some("CLANCY_UPSCALER_SCALE"),
    },
    Setting {
        key: "upscaler_sharpening",
        page: Page::Picture,
        label: "Upscaler sharpening",
        about: "Sharpening strength for the upscaled picture (off to 1.0): runs AMD RCAS or CAS under DLSS, FSR's own RCAS under FSR, none with the title's own upscaler.",
        target: Target::Sharpening,
        choices: &[
            c("off", 0.0),
            c("0.1", 0.1),
            c("0.2", 0.2),
            c("0.3", 0.3),
            c("0.4", 0.4),
            c("0.5", 0.5),
            c("0.6", 0.6),
            c("0.7", 0.7),
            c("0.8", 0.8),
            c("0.9", 0.9),
            c("1", 1.0),
        ],
        when: When::Now,
        env: Some("CLANCY_SHARPENING"),
    },
    Setting {
        key: "upscaler_sharpener",
        page: Page::Picture,
        label: "DLSS sharpener",
        about: "Sharpening filter used with DLSS: AMD RCAS (anti-ringing + denoise, default), AMD CAS (contrast-adaptive micro-contrast) or NVIDIA Image Scaling (follows edges). Switches live.",
        target: Target::Sharpener,
        choices: &[c("rcas", 0.0), c("cas", 1.0), c("nis", 2.0)],
        when: When::Now,
        env: Some("CLANCY_SHARPENER"),
    },
    Setting {
        key: "ray_reconstruction",
        page: Page::Picture,
        label: "Ray Reconstruction",
        about: "Use DLSS to denoise ray-traced reflections and shadows. Requires nvngx_dlssd.dll. The title's spatial filters are configured at startup.",
        target: Target::RayReconstruction,
        choices: &[c("off", 0.0), c("on", 1.0)],
        when: When::Now,
        env: Some("CLANCY_RR"),
    },
    Setting {
        key: "rr_preset",
        page: Page::Picture,
        label: "Ray Reconstruction preset",
        about: "The model Ray Reconstruction works with. Default: the one NVIDIA's library picks for this driver.",
        target: Target::RrPreset,
        choices: &[c("d", 4.0), c("e", 5.0)],
        when: When::Now,
        env: Some("CLANCY_RR_PRESET"),
    },
    Setting {
        key: "rr_raw",
        page: Page::Picture,
        label: "Raw reflections (Beer RR)",
        about: "Ray Reconstruction gets every reflection ray of a frame as it is, each with random numbers of its own. Costs frames.",
        target: Target::RrRaw,
        choices: SWITCH,
        when: When::Start("its programs are made before the game begins"),
        env: Some("CLANCY_RR_RAW"),
    },
    Setting {
        key: "dlss_preset",
        page: Page::Picture,
        label: "DLSS model",
        about: "The model DLSS works with. Default: M, and K at native size, where M costs more of the card's time.",
        target: Target::DlssPreset,
        choices: &[c("k", 11.0), c("j", 10.0), c("m", 13.0), c("l", 12.0)],
        when: When::Now,
        env: Some("CLANCY_DLSS_PRESET"),
    },
    Setting {
        key: "fsr4_int8",
        page: Page::Picture,
        label: "FSR 4 INT8 model",
        about: "FSR with your own amd_fidelityfx_upscaler_dx12.dll from the folder fsr4-int8 in the Clancy folder (%LOCALAPPDATA%\\clancy, if you have not moved it) in the place of AMD's.",
        target: Target::Fsr4Int8,
        choices: SWITCH,
        when: When::Start("AMD's library is loaded once, before the game begins"),
        env: Some("CLANCY_FSR4_INT8"),
    },
    Setting {
        key: "full_reflections",
        page: Page::Picture,
        label: "Reflections in full detail",
        about: "Traces the reflections on water, glass and wet ground for every pixel at every quality, as the title does at its finest alone. Costs frames.",
        target: Target::FullReflections,
        choices: SWITCH,
        when: When::Reset,
        env: Some("CLANCY_FULL_REFLECTIONS"),
    },
    Setting {
        key: "reflection_sparkles",
        page: Page::Picture,
        label: "Calmer reflections",
        about: "With DLSS, takes away most of the white points that flash in reflections on shiny floors. Costs a little frame rate and 15 to 50 MB of the card's memory.",
        target: Target::ReflectionSparkles,
        choices: SWITCH,
        when: When::Now,
        env: Some("CLANCY_CALM_REFLECTIONS"),
    },
    Setting {
        key: "fsr4_model",
        page: Page::Picture,
        label: "FSR 4 model (experimental)",
        about: "Experimental: which of the FSR 4 models in AMD's library upscales the picture. The default leaves AMD's own pick for the card. Lite takes the least card time. AMD RX 6000, RX 7000 and RX 9000 cards, while FSR 4 runs.",
        target: Target::Fsr4Model,
        choices: &[c("int8", 1.0), c("int8-rdna2", 2.0), c("lite", 3.0)],
        when: When::Start("AMD's library is given the model once, when FSR is made ready at start"),
        env: Some("CLANCY_FSR4_MODEL"),
    },
    Setting {
        key: "fsr_ray_regen",
        page: Page::Picture,
        label: "FSR Ray Regeneration (experimental)",
        about: "Experimental, off by default: AMD's Ray Regeneration denoiser (amd_fidelityfx_denoiser_dx12.dll, beside FSR's files) cleans the picture before FSR upscales it, guided by the game's G-buffer, depth, motion and camera. Costs card time and card memory. AMD's library runs it on RX 9000 cards only, while FSR is the upscaler; dimmed elsewhere, with the reason. AMD cards.",
        target: Target::FsrRayRegen,
        choices: SWITCH,
        when: When::Now,
        env: Some("CLANCY_FSR_RAY_REGEN"),
    },
    Setting {
        key: "neural_rendering",
        page: Page::Picture,
        label: "Neural Rendering (DLSS 5)",
        about: "Off by default. Needs DLSS or FSR as the upscaler, a card and driver that have it, and NVIDIA's own nvngx_dlssnr.dll, which you put into the dlss folder.",
        target: Target::NeuralRendering,
        choices: &[c("off", 0.0), c("on", 1.0)],
        when: When::Now,
        env: None,
    },
    Setting {
        key: "neural_rendering_scale",
        page: Page::Picture,
        label: "Neural Rendering resolution",
        about: "Sets the model resolution. Lower settings reduce GPU work and fine detail. The display resolution stays the same.",
        target: Target::NeuralRenderingScale,
        choices: &[c("100%", 1.0), c("75%", 0.75), c("50%", 0.5)],
        when: When::Now,
        env: None,
    },
    Setting {
        key: "hud_placement",
        page: Page::Picture,
        label: "HUD placement",
        about: "Experimental: where the radar is on a picture wider than 16:9, beside the rest of the interface or at the screen's edge.",
        target: Target::HudPlacement,
        choices: &[c("centered", 0.0), c("screen edges", 1.0)],
        when: When::Now,
        env: Some("CLANCY_HUD_PLACEMENT"),
    },
    Setting {
        key: "hud_scale",
        page: Page::Picture,
        label: "HUD scale",
        about: "Experimental: the size of the radar, which stays in the lower left corner. Not at 3840x2160, where the engine draws the interface into the picture itself.",
        target: Target::HudScale,
        choices: &[c("50%", 0.5), c("75%", 0.75), c("100%", 1.0), c("125%", 1.25), c("150%", 1.5)],
        when: When::Now,
        env: Some("CLANCY_HUD_SCALE"),
    },
    Setting {
        key: "color_temperature",
        page: Page::Picture,
        label: "Color temperature",
        about: "Makes the finished picture cooler (below 0: less yellow, more blue) or warmer, not the interface over it.",
        target: Target::Warmth,
        choices: &[
            c("-100%", -1.0),
            c("-80%", -0.8),
            c("-60%", -0.6),
            c("-50%", -0.5),
            c("-40%", -0.4),
            c("-30%", -0.3),
            c("-20%", -0.2),
            c("-10%", -0.1),
            c("0%", 0.0),
            c("+10%", 0.1),
            c("+20%", 0.2),
            c("+30%", 0.3),
            c("+40%", 0.4),
            c("+50%", 0.5),
            c("+60%", 0.6),
            c("+80%", 0.8),
            c("+100%", 1.0),
        ],
        when: When::Now,
        env: None,
    },
    Setting {
        key: "color_cine",
        page: Page::Picture,
        label: "Cinema look",
        about: "A film look: richer colors, a little more contrast and warmer light.",
        target: Target::Filter(Filter::Cine),
        choices: &[c("off", 0.0), c("0.25", 0.25), c("0.5", 0.5), c("0.75", 0.75), c("1", 1.0)],
        when: When::Now,
        env: Some("CLANCY_COLOR_CINE"),
    },
    Setting {
        key: "color_saturation",
        page: Page::Picture,
        label: "Saturation",
        about: "To the left, paler colors, down to black and white; to the right, more vivid ones.",
        target: Target::Filter(Filter::Saturation),
        choices: &[c("0.0", 0.0), c("0.1", 0.1), c("0.2", 0.2), c("0.3", 0.3), c("0.4", 0.4), c("0.5", 0.5), c("0.6", 0.6), c("0.7", 0.7), c("0.8", 0.8), c("0.9", 0.9), c("1.0", 1.0), c("1.1", 1.1), c("1.2", 1.2), c("1.3", 1.3), c("1.4", 1.4), c("1.5", 1.5)],
        when: When::Now,
        env: Some("CLANCY_COLOR_SATURATION"),
    },
    Setting {
        key: "color_contrast",
        page: Page::Picture,
        label: "Contrast",
        about: "To the left, a flatter picture; to the right, darker shadows and brighter lights.",
        target: Target::Filter(Filter::Contrast),
        choices: &[c("0.5", 0.5), c("0.6", 0.6), c("0.7", 0.7), c("0.8", 0.8), c("0.9", 0.9), c("1.0", 1.0), c("1.1", 1.1), c("1.2", 1.2), c("1.3", 1.3), c("1.4", 1.4), c("1.5", 1.5)],
        when: When::Now,
        env: Some("CLANCY_COLOR_CONTRAST"),
    },
    Setting {
        key: "color_tint",
        page: Page::Picture,
        label: "Tint color",
        about: "The color laid over the picture.",
        target: Target::Filter(Filter::TintHue),
        choices: &[c("red", 0.0), c("orange", 30.0), c("gold", 50.0), c("green", 120.0), c("teal", 180.0), c("blue", 215.0), c("violet", 275.0), c("rose", 330.0)],
        when: When::Now,
        env: Some("CLANCY_COLOR_TINT"),
    },
    Setting {
        key: "color_tint_strength",
        page: Page::Picture,
        label: "Tint strength",
        about: "How much of the tint goes into the picture.",
        target: Target::Filter(Filter::TintStrength),
        choices: &[c("off", 0.0), c("0.1", 0.1), c("0.2", 0.2), c("0.3", 0.3), c("0.4", 0.4), c("0.5", 0.5), c("0.6", 0.6), c("0.7", 0.7), c("0.8", 0.8), c("0.9", 0.9), c("1", 1.0)],
        when: When::Now,
        env: Some("CLANCY_COLOR_TINT_STRENGTH"),
    },
    Setting {
        key: "color_two_strip",
        page: Page::Picture,
        label: "Early color film",
        about: "Like the first color films: skin and reds turn orange, sky and leaves blue-green.",
        target: Target::Filter(Filter::TwoStrip),
        choices: &[c("off", 0.0), c("0.1", 0.1), c("0.2", 0.2), c("0.3", 0.3), c("0.4", 0.4), c("0.5", 0.5), c("0.6", 0.6), c("0.7", 0.7), c("0.8", 0.8), c("0.9", 0.9), c("1", 1.0)],
        when: When::Now,
        env: Some("CLANCY_COLOR_TWO_STRIP"),
    },
    Setting {
        key: "color_split",
        page: Page::Picture,
        label: "Shadow and light tint",
        about: "Tints the dark parts and the bright parts, each in a color of its own: the two rows below.",
        target: Target::Filter(Filter::Split),
        choices: &[c("off", 0.0), c("0.1", 0.1), c("0.2", 0.2), c("0.3", 0.3), c("0.4", 0.4), c("0.5", 0.5), c("0.6", 0.6), c("0.7", 0.7), c("0.8", 0.8), c("0.9", 0.9), c("1", 1.0)],
        when: When::Now,
        env: Some("CLANCY_COLOR_SPLIT"),
    },
    Setting {
        key: "color_shadow_tint",
        page: Page::Picture,
        label: "Shadows' color",
        about: "The color the dark parts take.",
        target: Target::Filter(Filter::ShadowHue),
        choices: &[c("red", 0.0), c("orange", 30.0), c("gold", 50.0), c("green", 120.0), c("teal", 180.0), c("blue", 215.0), c("violet", 275.0), c("rose", 330.0)],
        when: When::Now,
        env: Some("CLANCY_COLOR_SHADOW_TINT"),
    },
    Setting {
        key: "color_light_tint",
        page: Page::Picture,
        label: "Lights' color",
        about: "The color the bright parts take.",
        target: Target::Filter(Filter::LightHue),
        choices: &[c("red", 0.0), c("orange", 30.0), c("gold", 50.0), c("green", 120.0), c("teal", 180.0), c("blue", 215.0), c("violet", 275.0), c("rose", 330.0)],
        when: When::Now,
        env: Some("CLANCY_COLOR_LIGHT_TINT"),
    },
    Setting {
        key: "color_neutral_greys",
        page: Page::Picture,
        label: "Grays without pink",
        about: "Takes the pink out of roads, pavements and light walls, and leaves the other colors alone.",
        target: Target::Filter(Filter::NeutralGreys),
        choices: &[c("off", 0.0), c("0.1", 0.1), c("0.2", 0.2), c("0.3", 0.3), c("0.4", 0.4), c("0.5", 0.5), c("0.6", 0.6), c("0.7", 0.7), c("0.8", 0.8), c("0.9", 0.9), c("1", 1.0)],
        when: When::Now,
        env: Some("CLANCY_COLOR_NEUTRAL_GREYS"),
    },
    Setting {
        key: "color_clarity",
        page: Page::Picture,
        label: "Clarity",
        about: "Brings out the relief: walls, leaves, faces.",
        target: Target::Filter(Filter::Clarity),
        choices: &[c("off", 0.0), c("0.1", 0.1), c("0.2", 0.2), c("0.3", 0.3), c("0.4", 0.4), c("0.5", 0.5), c("0.6", 0.6), c("0.7", 0.7), c("0.8", 0.8), c("0.9", 0.9), c("1", 1.0)],
        when: When::Now,
        env: Some("CLANCY_COLOR_CLARITY"),
    },
    Setting {
        key: "color_sharpness",
        page: Page::Picture,
        label: "Final sharpness",
        about: "Sharpens the finished picture. It adds to the upscaler's sharpening: one of the two is enough.",
        target: Target::Filter(Filter::Sharpness),
        choices: &[c("off", 0.0), c("0.1", 0.1), c("0.2", 0.2), c("0.3", 0.3), c("0.4", 0.4), c("0.5", 0.5), c("0.6", 0.6), c("0.7", 0.7), c("0.8", 0.8), c("0.9", 0.9), c("1", 1.0)],
        when: When::Now,
        env: Some("CLANCY_COLOR_SHARPNESS"),
    },
    Setting {
        key: "color_grain",
        page: Page::Picture,
        label: "Film grain",
        about: "A fine grain over the picture, as on film.",
        target: Target::Filter(Filter::Grain),
        choices: &[c("off", 0.0), c("0.1", 0.1), c("0.2", 0.2), c("0.3", 0.3), c("0.4", 0.4), c("0.5", 0.5), c("0.6", 0.6), c("0.7", 0.7), c("0.8", 0.8), c("0.9", 0.9), c("1", 1.0)],
        when: When::Now,
        env: Some("CLANCY_COLOR_GRAIN"),
    },
    Setting {
        key: "color_vignette",
        page: Page::Picture,
        label: "Darker corners",
        about: "Gently darkens the picture towards its corners.",
        target: Target::Filter(Filter::Vignette),
        choices: &[c("off", 0.0), c("0.1", 0.1), c("0.2", 0.2), c("0.3", 0.3), c("0.4", 0.4), c("0.5", 0.5), c("0.6", 0.6), c("0.7", 0.7), c("0.8", 0.8), c("0.9", 0.9), c("1", 1.0)],
        when: When::Now,
        env: Some("CLANCY_COLOR_VIGNETTE"),
    },
    Setting {
        key: "exposure",
        page: Page::Picture,
        label: "Exposure (EV)",
        about: "Makes the finished picture brighter or darker, not the interface over it (-2.0 to +2.0 EV).",
        target: Target::Exposure,
        choices: &[
            c("-2.0", -2.0),
            c("-1.5", -1.5),
            c("-1.0", -1.0),
            c("-0.75", -0.75),
            c("-0.5", -0.5),
            c("-0.25", -0.25),
            c("0.0", 0.0),
            c("+0.25", 0.25),
            c("+0.5", 0.5),
            c("+0.75", 0.75),
            c("+1.0", 1.0),
            c("+1.5", 1.5),
            c("+2.0", 2.0),
        ],
        when: When::Now,
        env: Some("CLANCY_EXPOSURE"),
    },
    Setting {
        key: "frame_generation",
        page: Page::Picture,
        label: "Frame generation",
        about: "Pictures generated between the title's frames: one to five to each (2x to 6x with DLSS where the card can; FSR is 2x). Needs DLSS or FSR as the upscaler.",
        target: Target::FrameGeneration,
        choices: &[c("off", 0.0), c("2x", 1.0), c("3x", 2.0), c("4x", 3.0), c("5x", 4.0), c("6x", 5.0)],
        when: When::Now,
        env: Some("CLANCY_FRAME_GENERATION"),
    },
    Setting {
        key: "frame_generator",
        page: Page::Picture,
        label: "Frame generator",
        about: "What generates the pictures between the title's frames: NVIDIA DLSS frame generation (Streamline; RTX 40/50 or MFG-Unlocker), AMD FSR (2x on any card) or Intel XeSS (2x on any card, more on Intel's).",
        target: Target::FrameGenerator,
        choices: &[c("dlss", 1.0), c("fsr", 2.0), c("xess", 5.0)],
        when: When::Now,
        env: Some("CLANCY_FRAME_GENERATOR"),
    },
    Setting {
        key: "stay_under_screen",
        page: Page::Picture,
        label: "Stay under the screen's rate",
        about: "Holds the game back so that the finished frames, generated ones too, stay just under what the screen shows. Never under 30 real ones.",
        target: Target::UnderScreen,
        choices: &[c("off", 0.0), c("on", 1.0)],
        when: When::Now,
        env: None,
    },
    Setting {
        key: "reflex",
        page: Page::Picture,
        label: "NVIDIA Reflex",
        about: "The driver starts each frame's game tick as late as the card can take the frame, so what the pad does shows sooner. Boost also holds the card at its highest clock. NVIDIA cards.",
        target: Target::Reflex,
        choices: &[c("off", 0.0), c("on", 1.0), c("boost", 2.0)],
        when: When::Now,
        env: Some("CLANCY_REFLEX"),
    },
    Setting {
        key: "antilag2",
        page: Page::Picture,
        label: "AMD Anti-Lag 2",
        about: "The driver starts each frame's game tick as late as the card can take the frame, so what the pad does shows sooner. AMD cards. Off by itself while frame generation runs; the last choice keeps it on beside FSR's (experimental), never beside XeSS, which has its own.",
        target: Target::AntiLag,
        choices: &[c("off", 0.0), c("on", 1.0), c("frame_gen", 2.0)],
        when: When::Now,
        env: Some("CLANCY_ANTILAG2"),
    },
    Setting {
        key: "frame_warp",
        page: Page::Picture,
        label: "Frame Warp",
        about: "Right before each picture is shown, it is turned a little to where the mouse or the stick looks by then, so a turn shows sooner. Works on every card. Not with FSR or XeSS frame generation. With DLSS frame generation it needs an RTX card and NVIDIA's nvngx_latewarp.dll (your own copy, in dlss\\ beside the program).",
        target: Target::FrameWarp,
        choices: SWITCH,
        when: When::Now,
        env: Some("CLANCY_FRAME_WARP"),
    },
    Setting {
        key: "frame_warp_reach",
        page: Page::Picture,
        label: "Frame Warp reach",
        about: "How far Frame Warp turns a picture at the most. Up to 1.9° NVIDIA's warp stays clean; more follows fast turns further but can leave holes and grain at the edges of things.",
        target: Target::FrameWarpReach,
        choices: &[c("1.0°", 1.0), c("1.5°", 1.5), c("1.9°", 1.9), c("2.5°", 2.5), c("3.0°", 3.0), c("4.0°", 4.0)],
        when: When::Now,
        env: Some("CLANCY_FRAME_WARP_MAX_DEG"),
    },
    Setting {
        key: "nvapi_cvv",
        page: Page::Picture,
        label: "NVAPI CPU-Visible VRAM (CVV)",
        about: "For an NVIDIA card with Resizable BAR where Windows has no memory of the card the processor writes (RTX 20, or Windows before 11 24H2): NVIDIA's driver gives it, which is faster than without. Changes nothing where Windows has it.",
        target: Target::NvapiCvv,
        choices: &[c("off", 0.0), c("on", 1.0)],
        when: When::Start("the card's memory is taken once, at the start"),
        env: Some("CLANCY_CVV"),
    },
    Setting {
        key: "sharper_textures",
        page: Page::Picture,
        label: "Sharper textures",
        about: "Loads textures for the size of the screen, not of the smaller picture an upscaler starts from, and no longer holds them back at high speed. Takes more memory on the card.",
        target: Target::SharperTextures,
        choices: &[c("off", 0.0), c("on", 1.0)],
        when: When::Now,
        env: None,
    },
    Setting {
        key: "texture_detail",
        page: Page::Picture,
        label: "Texture detail",
        about: "Streamed textures one or two levels coarser than the title asks for, at every distance: each level down takes about three quarters off the nearest textures' memory on the card. For a card whose memory fills (the VRAM row of the panel, F9).",
        target: Target::TextureDetail,
        choices: &[c("full", 0.0), c("1 level down", 1.0), c("2 levels down", 2.0)],
        when: When::Now,
        env: Some("CLANCY_TEXTURE_DETAIL"),
    },
    Setting {
        key: "depth_of_field",
        page: Page::Picture,
        label: "Depth of field",
        about: "Off: no blur, everything stays in focus.",
        target: Target::ScreenEffect(ScreenEffect::DepthOfField),
        choices: SWITCH,
        when: When::Now,
        env: Some("CLANCY_DEPTH_OF_FIELD"),
    },
    Setting {
        key: "first_person",
        page: Page::Picture,
        label: "First-person view",
        about: "Switches to the character's view on foot and while driving. F7 also toggles it. Game build b99f876b only.",
        target: Target::FirstPerson,
        choices: SWITCH,
        when: When::Now,
        env: Some("CLANCY_FIRST_PERSON"),
    },
    // (The first keeps its key from when it was the only one, so files that set it still do.)
    Setting {
        key: "first_person_fov",
        page: Page::Picture,
        label: "First-person FOV on foot",
        about: "Base horizontal field of view at 16:9, through the character's eyes on foot. Zoom still works. 84 is about the game's own.",
        target: Target::Fov(Fov::FirstOnFoot),
        choices: FOV_DEGREES,
        when: When::Now,
        env: None,
    },
    Setting {
        key: "first_person_vehicle_fov",
        page: Page::Picture,
        label: "First-person FOV in vehicles",
        about: "Base horizontal field of view at 16:9, through the character's eyes in any seat of a vehicle. Default: the angle on foot. Zoom still works.",
        target: Target::Fov(Fov::FirstInVehicle),
        choices: FOV_DEGREES_OR_GAME,
        when: When::Now,
        env: None,
    },
    Setting {
        key: "third_person_fov",
        page: Page::Picture,
        label: "Third-person FOV on foot",
        about: "Base horizontal field of view at 16:9, from behind the character on foot. Aiming still zooms.",
        target: Target::Fov(Fov::ThirdOnFoot),
        choices: FOV_DEGREES,
        when: When::Now,
        env: None,
    },
    Setting {
        key: "third_person_vehicle_fov",
        page: Page::Picture,
        label: "Third-person FOV in vehicles",
        about: "Base horizontal field of view at 16:9, from behind a vehicle the character is in. Aiming still zooms.",
        target: Target::Fov(Fov::ThirdInVehicle),
        choices: FOV_DEGREES,
        when: When::Now,
        env: None,
    },
    Setting {
        key: "vignette",
        page: Page::Picture,
        label: "Vignette",
        about: "Off: the corners of the picture are not darkened.",
        target: Target::ScreenEffect(ScreenEffect::Vignette),
        choices: SWITCH,
        when: When::Now,
        env: Some("CLANCY_VIGNETTE"),
    },
    Setting {
        key: "aim_vignette",
        page: Page::Picture,
        label: "Aim and speed vignette",
        about: "Experimental, game build b99f876b only. Off: no dark vignette when aiming or moving fast; the exposure then stays as it is too.",
        target: Target::ScreenEffect(ScreenEffect::AimVignette),
        choices: SWITCH,
        when: When::Start("the title's code is patched for it once, before it runs"),
        env: Some("CLANCY_AIM_VIGNETTE"),
    },
    Setting {
        key: "dark_edges",
        page: Page::Picture,
        label: "Dark screen edges",
        about: "Off: the top, the bottom and the sides of the picture are not darkened.",
        target: Target::ScreenEffect(ScreenEffect::DarkEdges),
        choices: SWITCH,
        when: When::Now,
        env: Some("CLANCY_DARK_EDGES"),
    },
    Setting {
        key: "heat_haze",
        page: Page::Picture,
        label: "Heat haze",
        about: "Off: the air over hot ground does not shimmer.",
        target: Target::ScreenEffect(ScreenEffect::HeatHaze),
        choices: SWITCH,
        when: When::Now,
        env: Some("CLANCY_HEAT_HAZE"),
    },
    Setting {
        // (Not `ray_tracing`: presets of earlier versions left an `off` there that did nothing, on PCs of players who never chose it.)
        key: "rays",
        page: Page::Picture,
        label: "Ray tracing",
        about: "Hardware: by the cores for rays of the card. Software: no rays; light and reflections are estimated by ordinary programs. Off: the light alone is, which costs the least.",
        target: Target::Light(Light::Rays),
        choices: &[c("hardware", 1.0), c("software", 2.0), c("off", 0.0)],
        when: When::Start("the title takes memory for what rays find when it loads it"),
        env: Some("CLANCY_RAY_TRACING"),
    },
    Setting {
        key: "hw_rt_host",
        page: Page::Picture,
        label: "RT build (hardware)",
        about: "The card's own builder, in memory of its own. There is no other way in this program.",
        target: Target::Light(Light::RaysBuild),
        choices: &[c("card", 1.0)],
        when: When::Now,
        env: None,
    },
    Setting {
        key: "hw_rt_positions",
        page: Page::Picture,
        label: "RT hit triangles (HW)",
        about: "Programs always find the triangles that rays hit. There is no other way in this program.",
        target: Target::Light(Light::RaysTriangles),
        choices: &[c("on", 1.0)],
        when: When::Now,
        env: None,
    },
    Setting {
        key: "hw_rt_compact",
        page: Page::Picture,
        label: "RT compaction (HW)",
        about: "Structures are made smaller when the title asks for it. There is no other way in this program.",
        target: Target::Light(Light::RaysCompaction),
        choices: &[c("title", 1.0)],
        when: When::Now,
        env: None,
    },
    Setting {
        key: "distant_rt_shadows",
        page: Page::Picture,
        label: "Distant RT shadows",
        about: "Off: far lights throw no shadows by rays, which is a little faster.",
        target: Target::Light(Light::DistantShadows),
        choices: SWITCH,
        when: When::Now,
        env: Some("CLANCY_DISTANT_RT_SHADOWS"),
    },
    Setting {
        key: "shadow_lift",
        page: Page::Picture,
        label: "Gray shadow lift",
        about: "Makes the dark parts of the finished picture lighter; bright ones and the interface stay. Not in HDR.",
        target: Target::Light(Light::ShadowLift),
        choices: &[
            c("off", 0.0),
            c("10%", 0.03),
            c("20%", 0.06),
            c("30%", 0.09),
            c("40%", 0.12),
            c("50%", 0.15),
            c("60%", 0.18),
            c("70%", 0.21),
            c("80%", 0.24),
            c("90%", 0.27),
            c("100%", 0.3),
        ],
        when: When::Now,
        env: Some("CLANCY_SHADOW_LIFT"),
    },
    Setting {
        key: "water_light",
        page: Page::Picture,
        label: "Water light",
        about: "Off: no light in the depth of water, which is darker and bluer then, and a little faster.",
        target: Target::Light(Light::Water),
        choices: SWITCH,
        when: When::Now,
        env: Some("CLANCY_WATER_LIGHT"),
    },
    Setting {
        key: "leave_out",
        page: Page::Picture,
        label: "Heap defrag and heat haze",
        about: "Left out: neither the heap's defragmentation nor the shimmering air run. For tests.",
        target: Target::Light(Light::Passes),
        choices: &[c("run", 1.0), c("left out", 0.0)],
        when: When::Now,
        env: Some("CLANCY_LEAVE_OUT"),
    },
    Setting {
        key: "light_estimate",
        page: Page::Picture,
        label: "Light estimate",
        about: "Puts an estimate where rays would find the light of walls and floors. More is brighter in the shade; off, rooms are dark. Only with ray tracing off.",
        target: Target::Light(Light::Estimate),
        choices: &[c("0.8", 0.8), c("1", 1.0), c("0.5", 0.5), c("off", 0.0)],
        when: When::Now,
        env: Some("CLANCY_AMBIENT"),
    },
    Setting {
        key: "neutral_probe",
        page: Page::Picture,
        label: "Neutral probe light",
        about: "The same faint grey light everywhere in place of the light estimate. Only with ray tracing off.",
        target: Target::Light(Light::Neutral),
        choices: &[c("off", 0.0), c("on", 0.3)],
        when: When::Now,
        env: Some("CLANCY_PROBE_NEUTRAL"),
    },
    Setting {
        key: "reflection_estimate",
        page: Page::Picture,
        label: "Reflection estimate",
        about: "Reflections show an estimate of what is around. Its colours are rough. Only with ray tracing off.",
        target: Target::Light(Light::Reflections),
        choices: &[c("off", 0.0), c("on", 1.0)],
        when: When::Now,
        env: Some("CLANCY_AMBIENT_SPECULAR"),
    },
    Setting {
        key: "fog_cap",
        page: Page::Picture,
        label: "Fog brightness cap",
        about: "The most fog and haze are lit, as a multiple of the light around. Less is less glow. Needs the light estimate. Only with ray tracing off.",
        target: Target::Light(Light::Air),
        choices: &[c("1", 1.0), c("0.5", 0.5), c("0.6", 0.6), c("0.75", 0.75), c("1.5", 1.5), c("2", 2.0), c("no cap", 0.0)],
        when: When::Now,
        env: Some("CLANCY_AMBIENT_AIR"),
    },
    Setting {
        key: "mirror_light",
        page: Page::Picture,
        label: "Mirror light",
        about: "Lights the room in mirrors, which is black otherwise. More is brighter. Needs the light estimate. Only with ray tracing off.",
        target: Target::Light(Light::Mirror),
        choices: &[c("1", 1.0), c("off", 0.0), c("2", 2.0), c("4", 4.0)],
        when: When::Now,
        env: Some("CLANCY_MIRROR_AMBIENT"),
    },
    Setting {
        key: "mip_bias",
        page: Page::Picture,
        label: "Texture LOD bias",
        about: "Below 0 surfaces are sharper and may flicker. Auto follows the upscaler's render size; auto-soft is one level less.",
        target: Target::MipBias,
        choices: MIP_BIASES,
        when: When::Start("the title makes its samplers when it starts"),
        env: Some("CLANCY_MIP_BIAS"),
    },
    Setting {
        key: "darkening_strength",
        page: Page::Picture,
        label: "Screen darkening strength",
        about: "How much of the dark screen edges and of the overlay there is. Custom: as their own options say.",
        target: Target::Darkening,
        choices: &[c("custom", -1.0), c("0%", 0.0), c("25%", 0.25), c("50%", 0.5), c("75%", 0.75), c("100%", 1.0)],
        when: When::Now,
        env: Some("CLANCY_DARKENING_STRENGTH"),
    },
    Setting {
        key: "screen_overlay",
        page: Page::Picture,
        label: "Screen overlay",
        about: "Off: no texture is laid over the whole picture.",
        target: Target::ScreenEffect(ScreenEffect::Overlay),
        choices: SWITCH,
        when: When::Now,
        env: Some("CLANCY_SCREEN_OVERLAY"),
    },
    Setting {
        key: "lens_flares",
        page: Page::Picture,
        label: "Lens flare",
        about: "Off: the sun and lamps make no flares in the lens.",
        target: Target::ScreenEffect(ScreenEffect::LensFlare),
        choices: SWITCH,
        when: When::Now,
        env: Some("CLANCY_LENS_FLARE"),
    },
    Setting {
        key: "film_grain",
        page: Page::Picture,
        label: "Film grain",
        about: "Off: no noise is laid over the picture.",
        target: Target::ScreenEffect(ScreenEffect::Grain),
        choices: SWITCH,
        when: When::Now,
        env: Some("CLANCY_FILM_GRAIN"),
    },
    Setting {
        key: "weather",
        page: Page::Picture,
        label: "Weather",
        about: "Rain: wet weathers bring rain that falls. Varied: every weather in turn too, seasons and story not followed.",
        target: Target::WeatherLook,
        choices: &[c("game", 0.0), c("rain", 1.0), c("varied", 2.0)],
        when: When::Start("the title's code is patched for it once, before it runs"),
        env: Some("CLANCY_WEATHER"),
    },
    Setting {
        key: "draw_distance",
        page: Page::Picture,
        label: "Draw distance",
        about: "Scales object and grass detail distances and raises small-object culling below 100% to cut CPU draw calls live.",
        target: Target::DrawScale,
        choices: DRAW_SCALE,
        when: When::Now,
        env: Some("CLANCY_DRAW_DISTANCE"),
    },
    Setting {
        key: "crowd_density",
        page: Page::Picture,
        label: "Crowd density",
        about: "Scales ambient pedestrian and scenario spawn density live (0% to 150%) to cut CPU AI and draw load (b99f876b).",
        target: Target::CrowdDensity,
        choices: DENSITY_SCALE,
        when: When::Now,
        env: Some("CLANCY_CROWD_DENSITY"),
    },
    Setting {
        key: "traffic_density",
        page: Page::Picture,
        label: "Traffic density",
        about: "Scales road and parked vehicle spawn density live (0% to 150%) to cut CPU simulation and draw load (b99f876b).",
        target: Target::TrafficDensity,
        choices: DENSITY_SCALE,
        when: When::Now,
        env: Some("CLANCY_TRAFFIC_DENSITY"),
    },
    Setting {
        key: "car_detail_distance",
        page: Page::Picture,
        label: "Car detail distance",
        about: "How far cars keep their full detail, as a share of the game's own (10% to 150%). The game has a distance of its own for cars, which Draw distance and Object detail distance do not change. Lower helps most in fights and explosions with many cars or wrecks around, and little in normal play. At 50% small loose parts of wrecks go sooner; from 37.5% down cars further off get simpler lights and trim; at 25% and lower cars close by look blocky.",
        target: Target::CarDetailDistance,
        choices: CAR_DETAIL,
        when: When::Now,
        env: None,
    },
    Setting {
        key: "scaling_mode",
        page: Page::Picture,
        label: "Render scale (title's)",
        about: "How large the title draws for its own upscaler, as a part of the output size; DLSS and FSR have their own.",
        // advancedGraphics.scalingMode: frame_render_ratio_by_mode_q.
        target: field(0x594, Kind::I32),
        choices: &[
            c("1/1", 0.0),
            c("1/2", 1.0),
            c("2/3", 2.0),
            c("3/4", 3.0),
            c("4/5", 4.0),
            c("5/6", 5.0),
            c("7/8", 6.0),
            c("9/10", 7.0),
            c("11/12", 8.0),
            c("14/15", 9.0),
            c("29/30", 10.0),
        ],
        when: When::Start("the title's upscaler is set up once, at start"),
        env: None,
    },
    Setting {
        key: "taa",
        page: Page::Picture,
        label: "Temporal anti-aliasing",
        about: "The title's temporal anti-aliasing: 0 turns it off, above 0 on (1 is the title's default).",
        // graphics.taa: frame_settings_apply_sharpen_taa_fsr (> 0, == 1).
        target: field(0x4CC, Kind::I32),
        choices: &[c("0", 0.0), c("1", 1.0), c("2", 2.0)],
        when: When::Reset,
        env: None,
    },
    Setting {
        key: "motion_blur",
        page: Page::Picture,
        label: "Motion blur",
        about: "The title's motion blur.",
        // advancedGraphics.motionBlur: frame_settings_apply_motion_blur.
        target: field(0x56C, Kind::Bool),
        choices: SWITCH,
        when: When::Reset,
        env: None,
    },
    Setting {
        key: "motion_blur_limit",
        page: Page::Picture,
        label: "Motion blur limit",
        about: "Longest blur, the limit of the motion blur's length (the title's default is 16).",
        // advancedGraphics.motionBlurLimit: read every frame by
        // frame_settings_apply_motion_blur.
        target: field(0x570, Kind::F32),
        choices: &[c("4", 4.0), c("8", 8.0), c("12", 12.0), c("16", 16.0), c("24", 24.0), c("32", 32.0)],
        when: When::Now,
        env: None,
    },
    Setting {
        key: "motion_blur_scale",
        page: Page::Picture,
        label: "Motion blur scale",
        about: "Strength of the motion blur, a factor on its length (the title's default is 1).",
        target: field(0x574, Kind::F32),
        choices: &[c("0.25", 0.25), c("0.5", 0.5), c("0.75", 0.75), c("1", 1.0), c("1.5", 1.5), c("2", 2.0)],
        when: When::Now,
        env: None,
    },
    Setting {
        key: "gamma",
        page: Page::Picture,
        label: "Gamma",
        about: "The picture's gamma, 2.4 at the title's default of 15 (gamma x 0.0533 + 1.6).",
        // graphics.gamma: frame_render_settings_init_q at the renderer's
        // start, and frame_settings_listener_gamma_q, a listener of the
        // settings manager's, at every apply that changes it.
        target: field(0x490, Kind::U32),
        choices: &[
            c("0", 0.0), c("1", 1.0), c("2", 2.0), c("3", 3.0), c("4", 4.0), c("5", 5.0), c("6", 6.0), c("7", 7.0),
            c("8", 8.0), c("9", 9.0), c("10", 10.0), c("11", 11.0), c("12", 12.0), c("13", 13.0), c("14", 14.0),
            c("15", 15.0), c("16", 16.0), c("17", 17.0), c("18", 18.0), c("19", 19.0), c("20", 20.0), c("21", 21.0),
            c("22", 22.0), c("23", 23.0), c("24", 24.0), c("25", 25.0), c("26", 26.0), c("27", 27.0), c("28", 28.0),
            c("29", 29.0), c("30", 30.0),
        ],
        when: When::Now,
        env: None,
    },
    Setting {
        key: "sync_interval",
        page: Page::Picture,
        label: "Sync interval",
        about: "Every picture stays for so many refreshes of the screen; default shows each as soon as it is there.",
        // video.vSync: frame_settings_target_fps.
        target: field(0x664, Kind::U32),
        choices: &[c("1", 1.0), c("2", 2.0), c("3", 3.0), c("4", 4.0)],
        when: When::Reset,
        env: None,
    },
    Setting {
        key: "panel_scale",
        page: Page::Picture,
        label: "Performance overlay size",
        about: "Resize the F9 performance overlay and its text. Large sizes shrink to fit the screen.",
        target: Target::PanelScale,
        choices: PANEL_SCALES,
        when: When::Now,
        env: Some("CLANCY_PANEL_SCALE"),
    },
    Setting {
        key: "panel_side",
        page: Page::Picture,
        label: "F9 panel side",
        about: "Put the F9 performance overlay in the top left (the default) or the top right corner of the screen.",
        target: Target::PanelSide,
        choices: PANEL_SIDES,
        when: When::Now,
        env: Some("CLANCY_HUD_SIDE"),
    },
    untested("desired_fps", "Desired frame rate", "A frame rate the title keeps beside the cap; no reader of it was found.", 0x49c, Kind::U32, &[c("30", 30.0), c("40", 40.0), c("60", 60.0)], When::Now),
    untested("directional_shadow_quality", "Sun shadow quality", "Quality of the sun's shadows.", 0x4a0, Kind::I32, QUALITY, When::Reset),
    untested("global_illumination_quality", "Global illumination quality", "Quality of the global illumination.", 0x4a8, Kind::I32, QUALITY, When::Reset),
    untested("graphics_quality_preset", "Graphics quality preset", "The title's graphics preset number; no reader of it was found.", 0x4ac, Kind::F32, &[c("0", 0.0), c("1", 1.0), c("2", 2.0), c("3", 3.0)], When::Now),
    untested("lighting_quality", "Lighting quality", "Quality of the lighting.", 0x4b4, Kind::I32, QUALITY, When::Now),
    untested("local_shadow_quality", "Local shadow quality", "Quality of the shadows of local lights.", 0x4b8, Kind::I32, QUALITY, When::Reset),
    untested("mirror_quality", "Mirror quality", "Quality of mirror reflections.", 0x4bc, Kind::I32, QUALITY, When::Reset),
    untested("particle_quality", "Particle quality", "Quality of particles.", 0x4c0, Kind::I32, QUALITY, When::Now),
    untested("reflection_quality", "Reflection quality", "Quality of reflections.", 0x4c4, Kind::I32, QUALITY, When::Start("a crash was reported after changing reflections during play")),
    untested("subsurface_scatter_quality", "Subsurface scattering", "Quality of subsurface scattering (skin and the like).", 0x4c8, Kind::I32, QUALITY, When::Reset),
    untested("tessellation", "Tessellation", "Tessellation level.", 0x4d0, Kind::I32, QUALITY, When::Now),
    untested("texture_quality", "Texture quality", "Texture quality; no reader of it was found.", 0x4d4, Kind::I32, QUALITY, When::Now),
    untested("volumetrics_quality", "Volumetrics quality", "Fog and light shafts as a whole. The game leaves this one unused and goes by \"Volumetric lighting quality\" and \"Volumetric ray marching quality\": change those.", 0x4d8, Kind::I32, QUALITY, When::Now),
    untested("water_quality", "Water quality", "Water as a whole. The game leaves this one unused and goes by \"Water lighting quality\" and \"Water simulation quality\": change those.", 0x4dc, Kind::I32, QUALITY, When::Now),
    untested("async_compute_enabled", "Asynchronous compute", "Lets the title run work on its asynchronous compute queue.", 0x4f0, Kind::Bool, SWITCH, When::Now),
    untested("alpha_transmission", "Light through thin surfaces", "Quality of light through thin surfaces (leaves, cloth).", 0x4f4, Kind::I32, QUALITY, When::Now),
    untested("bvh_quality", "Ray-tracing structure quality", "Quality of the ray-tracing structures.", 0x4f8, Kind::I32, QUALITY, When::Now),
    untested("damage_models_enabled", "Damage models", "Damage models of vehicles and objects.", 0x4fc, Kind::Bool, SWITCH, When::Now),
    untested("decal_quality", "Decal quality", "Quality of decals.", 0x500, Kind::I32, QUALITY, When::Now),
    untested("decoration_texture_shift", "Decoration texture shift", "Resolution of decoration textures, as a power-of-two shift down.", 0x504, Kind::I32, &[c("0", 0.0), c("1", 1.0), c("2", 2.0), c("3", 3.0)], When::Reset),
    untested("deepsurface_quality", "Deep surface quality", "Quality of deep surfaces (snow, mud, sand that deforms).", 0x508, Kind::I32, QUALITY, When::Reset),
    untested("directional_screen_space_shadow_quality", "Sun screen-space shadows", "Quality of the sun's screen-space shadows.", 0x50c, Kind::F32, &[c("0", 0.0), c("1", 1.0), c("2", 2.0), c("3", 3.0)], When::Now),
    untested("fur_display_quality", "Fur display quality", "Quality of fur.", 0x514, Kind::I32, QUALITY, When::Now),
    untested("grass_lod", "Grass detail distance", "Distance scale of grass detail.", 0x518, Kind::F32, &[c("0.25", 0.25), c("0.5", 0.5), c("0.75", 0.75), c("1", 1.0), c("1.5", 1.5), c("2", 2.0), c("4", 4.0)], When::Now),
    untested("hair_gpu_memory_budget", "Hair memory budget", "Memory budget of hair on the card.", 0x51c, Kind::I32, QUALITY, When::Now),
    untested("hair_simulation_quality", "Hair simulation quality", "Quality of the hair simulation.", 0x520, Kind::I32, QUALITY, When::Now),
    untested("object_detail_distance", "Object detail distance", "Distance scale of object detail.", 0x524, Kind::F32, &[c("0.25", 0.25), c("0.5", 0.5), c("0.75", 0.75), c("1", 1.0), c("1.5", 1.5), c("2", 2.0), c("4", 4.0)], When::Now),
    untested("texture_distance_all", "Texture distance, all", "Texture detail distance scale, all textures.", 0x528, Kind::F32, &[c("0.25", 0.25), c("0.5", 0.5), c("0.75", 0.75), c("1", 1.0), c("1.5", 1.5), c("2", 2.0), c("4", 4.0)], When::Now),
    untested("texture_distance_high_mat", "Texture distance, high mat.", "Texture detail distance scale, high-detail materials.", 0x52c, Kind::F32, &[c("0.0625", 0.0625), c("0.125", 0.125), c("0.1875", 0.1875), c("0.25", 0.25), c("0.375", 0.375), c("0.5", 0.5), c("1", 1.0)], When::Now),
    untested("texture_distance_medium_mat", "Texture distance, medium mat.", "Texture detail distance scale, medium-detail materials.", 0x530, Kind::F32, &[c("0.125", 0.125), c("0.25", 0.25), c("0.375", 0.375), c("0.5", 0.5), c("0.75", 0.75), c("1", 1.0), c("2", 2.0)], When::Now),
    untested("texture_distance_low_mat", "Texture distance, low mat.", "Texture detail distance scale, low-detail materials.", 0x534, Kind::F32, &[c("0.25", 0.25), c("0.5", 0.5), c("0.75", 0.75), c("1", 1.0), c("1.5", 1.5), c("2", 2.0), c("4", 4.0)], When::Now),
    untested("texture_distance_buildings", "Texture distance, buildings", "Texture detail distance scale, buildings.", 0x538, Kind::F32, &[c("0.25", 0.25), c("0.5", 0.5), c("0.75", 0.75), c("1", 1.0), c("1.5", 1.5), c("2", 2.0), c("4", 4.0)], When::Now),
    untested("texture_distance_objects", "Texture distance, objects", "Texture detail distance scale, objects.", 0x53c, Kind::F32, &[c("0.25", 0.25), c("0.5", 0.5), c("0.75", 0.75), c("1", 1.0), c("1.5", 1.5), c("2", 2.0), c("4", 4.0)], When::Now),
    untested("texture_distance_hd_models", "Texture distance, HD models", "Texture detail distance scale, high-detail models.", 0x540, Kind::F32, &[c("0.25", 0.25), c("0.5", 0.5), c("0.75", 0.75), c("1", 1.0), c("1.5", 1.5), c("2", 2.0), c("4", 4.0)], When::Now),
    untested("texture_distance_lone_hd", "Texture distance, lone HD", "Texture detail distance scale, high-detail models without a parent.", 0x544, Kind::F32, &[c("0.25", 0.25), c("0.5", 0.5), c("0.75", 0.75), c("1", 1.0), c("1.5", 1.5), c("2", 2.0), c("4", 4.0)], When::Now),
    untested("texture_distance_distant", "Texture distance, distant", "Texture detail distance scale, distant models.", 0x548, Kind::F32, &[c("0.5", 0.5), c("1", 1.0), c("1.5", 1.5), c("2", 2.0), c("3", 3.0), c("4", 4.0), c("8", 8.0)], When::Now),
    untested("texture_distance_far_1", "Texture distance, far 1", "Texture detail distance scale, far models, level 1.", 0x54c, Kind::F32, &[c("1", 1.0), c("2", 2.0), c("3", 3.0), c("4", 4.0), c("6", 6.0), c("8", 8.0), c("16", 16.0)], When::Now),
    untested("texture_distance_far_2", "Texture distance, far 2", "Texture detail distance scale, far models, level 2.", 0x550, Kind::F32, &[c("2", 2.0), c("4", 4.0), c("6", 6.0), c("8", 8.0), c("12", 12.0), c("16", 16.0), c("32", 32.0)], When::Now),
    untested("texture_distance_far_3", "Texture distance, far 3", "Texture detail distance scale, far models, level 3.", 0x554, Kind::F32, &[c("4", 4.0), c("8", 8.0), c("12", 12.0), c("16", 16.0), c("24", 24.0), c("32", 32.0), c("64", 64.0)], When::Now),
    untested("texture_distance_far_4", "Texture distance, far 4", "Texture detail distance scale, far models, level 4.", 0x558, Kind::F32, &[c("8", 8.0), c("16", 16.0), c("24", 24.0), c("32", 32.0), c("48", 48.0), c("64", 64.0), c("128", 128.0)], When::Now),
    untested("small_cull_threshold", "Small object cull size", "Size under which small objects are not drawn.", 0x55c, Kind::F32, &[c("0", 0.0), c("0.5", 0.5), c("1", 1.0), c("2", 2.0), c("4", 4.0)], When::Now),
    untested("texture_upgrades_a_frame", "Texture upgrades a frame", "Texture detail upgrades the streamer makes a frame at most.", 0x560, Kind::I32, &[c("1", 1.0), c("2", 2.0), c("5", 5.0), c("10", 10.0), c("20", 20.0), c("40", 40.0)], When::Now),
    untested("texture_streaming_quality", "Texture streaming quality", "Quality of texture streaming.", 0x564, Kind::I32, QUALITY, When::Now),
    untested("lens_flares_screen_res_div_exponent", "Lens flare resolution shift", "Resolution of lens flares, as a power-of-two division of the screen.", 0x568, Kind::I32, &[c("0", 0.0), c("1", 1.0), c("2", 2.0), c("3", 3.0), c("4", 4.0)], When::Now),
    untested("people_texture_limit", "People texture limit", "Highest texture quality of people.", 0x57c, Kind::I32, QUALITY, When::Now),
    untested("people_props_texture_limit", "People props texture limit", "Highest texture quality of people's props.", 0x580, Kind::I32, QUALITY, When::Now),
    untested("pom_quality", "Parallax occlusion quality", "Quality of parallax occlusion mapping.", 0x584, Kind::I32, QUALITY, When::Now),
    untested("rt_directional_shadows", "Ray-traced sun shadows", "Ray-traced shadows of the sun.", 0x588, Kind::I32, QUALITY, When::Now),
    untested("rt_local_shadows", "Ray-traced local shadows", "Ray-traced shadows of local lights.", 0x58c, Kind::I32, QUALITY, When::Start("the title makes the scene they are traced in once, at start")),
    untested("rt_lod_light_shadows", "Ray-traced distant lights", "Ray-traced shadows of distant lights.", 0x590, Kind::Bool, SWITCH, When::Now),
    untested("rt_dynamic_shadows", "Ray-traced moving shadows", "Ray-traced shadows of moving objects.", 0x591, Kind::Bool, SWITCH, When::Now),
    untested("shadow_alpha_shadow_quality", "See-through shadow quality", "Quality of shadows of see-through surfaces.", 0x59c, Kind::I32, QUALITY, When::Now),
    untested("shadow_alpha_tinted_shadows", "Tinted see-through shadows", "Tinted shadows of see-through surfaces.", 0x5a0, Kind::Bool, SWITCH, When::Now),
    untested("shadow_grass_shadows", "Grass shadows", "Quality of grass shadows.", 0x5a4, Kind::I32, QUALITY, When::Now),
    untested("shadow_long_shadows", "Long shadows", "Long shadows.", 0x5a8, Kind::Bool, SWITCH, When::Now),
    untested("shadow_particle_shadows", "Particle shadows", "Shadows of particles.", 0x5a9, Kind::Bool, SWITCH, When::Now),
    untested("shadow_soft_shadows", "Soft shadows", "Soft shadows.", 0x5ac, Kind::I32, QUALITY, When::Reset),
    untested("sharpen_intensity", "Sharpening strength (adv.)", "A second sharpening strength, of the advanced part; no reader of it was found.", 0x5b4, Kind::F32, &[c("0", 0.0), c("0.25", 0.25), c("0.5", 0.5), c("0.75", 0.75), c("1", 1.0), c("1.25", 1.25), c("1.5", 1.5), c("2", 2.0)], When::Now),
    untested("ssro_sample_count", "Screen-space samples", "Samples of the screen-space reflection and occlusion.", 0x5b8, Kind::I32, &[c("1", 1.0), c("2", 2.0), c("4", 4.0), c("8", 8.0)], When::Now),
    untested("transfer_queues_enabled", "Transfer queues", "Lets the title use its transfer queues.", 0x5c4, Kind::Bool, SWITCH, When::Now),
    untested("tree_quality", "Tree quality", "Quality of trees.", 0x5c8, Kind::I32, QUALITY, When::Now),
    untested("tree_tessellation_enabled", "Tree tessellation", "Tessellation of trees.", 0x5cc, Kind::Bool, SWITCH, When::Now),
    untested("imposter_quality", "Imposter quality", "Quality of imposters (flat stand-ins for distant objects).", 0x5d0, Kind::I32, QUALITY, When::Now),
    untested("vehicle_lod_bias", "Vehicle detail bias", "Detail bias of vehicles.", 0x5d4, Kind::F32, &[c("-1", -1.0), c("-0.5", -0.5), c("0", 0.0), c("0.5", 0.5), c("1", 1.0)], When::Now),
    untested("vehicle_texture_limit", "Vehicle texture limit", "Highest texture quality of vehicles.", 0x5d8, Kind::I32, QUALITY, When::Now),
    untested("vehicle_hd_count", "High-detail vehicles", "Vehicles in high detail at once.", 0x5dc, Kind::I32, &[c("0", 0.0), c("1", 1.0), c("2", 2.0), c("3", 3.0), c("4", 4.0), c("6", 6.0), c("8", 8.0)], When::Now),
    untested("volumetrics_lighting_quality", "Volumetric lighting quality", "Quality of the lighting of volumetric effects.", 0x5e0, Kind::I32, QUALITY, When::Reset),
    untested("volumetrics_raymarch_quality", "Volumetric ray marching quality", "How finely fog and light shafts are sampled along each ray.", 0x5e4, Kind::I32, QUALITY, When::Reset),
    untested("volumetrics_raymarch_resolution_unclamped", "Volumetric full resolution", "Ray marching of volumetric effects at an unclamped resolution.", 0x5e8, Kind::Bool, SWITCH, When::Reset),
    untested("water_lighting_quality", "Water lighting quality", "Quality of the lighting of water.", 0x5ec, Kind::I32, QUALITY, When::Reset),
    untested("water_reflection_res_x", "Water reflection width", "Width of the water reflection.", 0x5f0, Kind::I32, &[c("256", 256.0), c("512", 512.0), c("1024", 1024.0), c("2048", 2048.0)], When::Now),
    untested("water_reflection_res_y", "Water reflection height", "Height of the water reflection.", 0x5f4, Kind::I32, &[c("128", 128.0), c("256", 256.0), c("512", 512.0), c("1024", 1024.0)], When::Now),
    untested("water_reflection_ssr", "Water screen-space reflection", "Screen-space reflections on water.", 0x5f8, Kind::Bool, SWITCH, When::Now),
    untested("water_simulation_quality", "Water simulation quality", "Quality of the water simulation.", 0x604, Kind::I32, QUALITY, When::Reset),
    untested("water_surface_wave_sim_quality", "Water wave simulation", "Quality of the water surface wave simulation.", 0x608, Kind::I32, QUALITY, When::Now),
    untested("water_tessellation_quality", "Water tessellation", "Tessellation of water.", 0x60c, Kind::I32, QUALITY, When::Now),
    untested("weapon_texture_limit", "Weapon texture limit", "Highest texture quality of weapons.", 0x610, Kind::I32, QUALITY, When::Now),
    untested("world_height_shadow_quality", "Height-map shadow quality", "Quality of the world height-map shadows.", 0x614, Kind::F32, &[c("0", 0.0), c("1", 1.0), c("2", 2.0), c("3", 3.0)], When::Now),
    untested("map_msaa", "Map multisampling", "Multisampling of the map.", 0x618, Kind::Bool, SWITCH, When::Now),
    untested("vrs_enabled", "Variable-rate shading", "Applies hardware Variable Rate Shading (2x1) to multi-RT G-Buffer passes on VRS-capable cards.", 0x619, Kind::Bool, SWITCH, When::Now),
    untested("timecycle_quality", "Time-of-day quality", "Quality of the time-of-day effects.", 0x61c, Kind::I32, QUALITY, When::Now),
    untested("texture_level_bias", "Texture level bias", "Texture level bias added by hand (below 0 sharper, above 0 blurrier).", 0x620, Kind::F32, &[c("-2", -2.0), c("-1", -1.0), c("-0.5", -0.5), c("0", 0.0), c("0.5", 0.5), c("1", 1.0)], When::Now),
    ours(
        "adapter",
        "Graphics card",
        "Which card draws the game, by its place in the PC's list of cards; another takes over if it cannot.",
        Ours::Adapter,
        &[c("#1", 1.0), c("#2", 2.0), c("#3", 3.0), c("#4", 4.0)],
        When::Start("everything is made with the card"),
        Some("CLANCY_ADAPTER"),
    ),
    ours(
        "monitor",
        "Monitor",
        "Which screen the game opens on; the main one if that is not there.",
        Ours::Monitor,
        &[c("#1", 1.0), c("#2", 2.0), c("#3", 3.0), c("#4", 4.0)],
        When::Start("the window opens there"),
        None,
    ),
    ours(
        "pace",
        "Frame pacing",
        "Each frame stays for the same number of screen refreshes. Auto: for as few as the PC keeps up with. Even: at even distances by the clock.",
        Ours::Pace,
        &[c("off", 0.0), c("auto", -1.0), c("even", -2.0), c("1", 1.0), c("2", 2.0), c("4", 4.0)],
        When::Now,
        Some("CLANCY_PACE"),
    ),
    ours(
        "skip_intro",
        "Skip intro videos",
        "On leaves out the videos before the menu; all leaves out the menu's moving pictures as well.",
        Ours::SkipIntro,
        &[c("off", 0.0), c("on", 1.0), c("all", 2.0)],
        When::Now,
        Some("CLANCY_SKIP_INTRO"),
    ),
    ours(
        "skip_start",
        "Skip start screen",
        "Presses A for you every two seconds until the world is there.",
        Ours::SkipStart,
        SWITCH,
        When::Now,
        Some("CLANCY_SKIP_START"),
    ),
    ours(
        "dark_title",
        "Dark title bar",
        "The window's title bar; auto is as Windows has its apps.",
        Ours::DarkTitle,
        &[c("off", 0.0), c("on", 1.0), c("auto", 2.0)],
        When::Now,
        Some("CLANCY_DARK_TITLE"),
    ),
    ours("keep_awake", "Keep screen on", "The screen stays on while the game runs.", Ours::KeepAwake, SWITCH, When::Now, Some("CLANCY_KEEP_AWAKE")),
    ours(
        "pause_idle",
        "Idle power saver",
        "Paused and not touched for this long, the game goes at 5 frames a second until you touch something.",
        Ours::PauseIdle,
        &[c("off", 0.0), c("1 min", 60.0), c("5 min", 300.0)],
        When::Now,
        Some("CLANCY_PAUSE_IDLE_SECS"),
    ),
    ours(
        "record_side",
        "Render thread priority boost",
        "The threads that draw stand as high as the game's other workers. It can make the sound crackle.",
        Ours::RecordSide,
        SWITCH,
        When::Start("the title makes its threads at start"),
        Some("CLANCY_RECORD_SIDE"),
    ),
    ours(
        "screenshot_folder",
        "Screenshot folder",
        "Where pictures of the screen go: beside your saves, in Pictures, or in Videos/Captures.",
        Ours::ScreenshotFolder,
        &[c("clancy", 0.0), c("pictures", 1.0), c("captures", 2.0)],
        When::Now,
        None,
    ),
    ours(
        "dsp_gain",
        "World speaker volume",
        "How loud the echo of rooms and the world's loudspeakers is.",
        Ours::SpeakerVolume,
        &[c("100%", 1.0), c("150%", 1.5), c("200%", 2.0), c("300%", 3.0), c("400%", 4.0)],
        When::Now,
        Some("CLANCY_DSP_GAIN"),
    ),
    ours(
        "aspect_ratio",
        "Aspect ratio",
        "The shape of the picture at a Resolution of 2560x1440, with as many lines: 21:9 is 3440x1440.",
        Ours::AspectRatio,
        &[c("16:9", 0.0), c("16:10", 1.0), c("21:9", 2.0), c("32:9", 3.0), c("4:3", 4.0), c("3:2", 5.0)],
        When::Start("the title makes its window and back buffers at this size once, at start"),
        Some("CLANCY_ASPECT"),
    ),
    ours(
        "supersampling",
        "Supersampling",
        "Draws a larger picture than the Resolution and brings it down to it. Only up to 3840x2160 (2560x1440 on Series S): 1.5 at 2560x1440, 2 at 1920x1080.",
        Ours::Supersampling,
        &[c("off", 0.0), c("1.25", 1.25), c("1.5", 1.5), c("2", 2.0)],
        When::Start("the title makes its window and back buffers at this size once, at start"),
        Some("CLANCY_SUPERSAMPLING"),
    ),
    ours(
        "stretch",
        "Stretch",
        "Fills a window of another shape with the picture, in place of black beside it.",
        Ours::Stretch,
        SWITCH,
        When::Now,
        Some("CLANCY_STRETCH"),
    ),
    ours(
        "pause_bars",
        "Black bars beside the pause menu",
        "On a picture wider than 16:9: black beside the pause menu and the map, in place of the world.",
        Ours::PauseBars,
        SWITCH,
        When::Now,
        Some("CLANCY_PAUSE_BARS"),
    ),
    ours(
        "cutscene_bars",
        "Black bars in cutscenes",
        "The game's black bars above and below its cutscenes.",
        Ours::CutsceneBars,
        SWITCH,
        When::Now,
        Some("CLANCY_CUTSCENE_BARS"),
    ),
    ours(
        "preload_workers",
        "Precompile workers",
        "How many threads compile shaders before the game starts. Auto: all of the processor's but two.",
        Ours::PreloadWorkers,
        &[c("auto", 0.0), c("1", 1.0), c("2", 2.0), c("4", 4.0), c("6", 6.0), c("8", 8.0), c("12", 12.0), c("16", 16.0), c("24", 24.0), c("32", 32.0)],
        When::Start("shaders are compiled before the title starts"),
        Some("CLANCY_PRELOAD_JOBS"),
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str, width: usize) -> usize {
        let mut lines = 1;
        let mut col = 0;
        for word in text.split_whitespace() {
            let w = word.chars().count();
            if col > 0 && col + 1 + w <= width {
                col += 1 + w;
            } else {
                if col > 0 {
                    lines += 1;
                }
                col = w;
            }
        }
        lines
    }

    #[test]
    fn resolution_offers_listed_and_patched_sizes_in_descending_order() {
        let def = SETTINGS.iter().find(|s| s.key == "resolution").unwrap();
        let sizes: Vec<(u32, u32)> = def.choices.iter().map(|c| size_of(c.value)).collect();
        assert!(sizes.windows(2).all(|pair| pair[0] > pair[1]));
        for (w, h) in TITLE_SIZES {
            assert!(sizes.contains(&(w, h)), "{w}x{h}");
            assert!(title_lists(w, h));
        }
        for c in def.choices {
            let (w, h) = size_of(c.value);
            assert_eq!(c.text, format!("{w}x{h}"));
            assert_eq!(output_choice(&c.text.to_uppercase()), Some((w, h)));
            // Only offer unlisted sizes covered by the hosted patches.
            if !title_lists(w, h) {
                assert!(w * 10 == h * 16 || [(1600, 900), (2560, 1080), (3440, 1440), (3840, 1080), (3840, 1600), (5120, 1440), (5120, 2160)].contains(&(w, h)), "{w}x{h}");
                assert!((640..=7680).contains(&w) && (360..=4320).contains(&h));
            }
        }
        assert_eq!(ui_plane(2560, 1600), (3840, 2400));
        assert_eq!(ui_plane(1920, 1200), (3840, 2400));
        assert_eq!(ui_plane(3840, 2400), (3878, 2424));
        assert_eq!(ui_plane(5120, 2160), (5171, 2182));
        assert_eq!(ui_plane(3840, 1600), (5184, 2160));
        assert_eq!(ui_plane(2560, 1080), (5120, 2160));
        assert_eq!(ui_plane(1920, 1080), (3840, 2160));
        assert_eq!(output_choice(" 2560x1600 "), Some((2560, 1600)));
        assert!(!title_lists(2560, 1600));
        assert_eq!(output_choice("3441x1440"), None);
    }

    #[test]
    fn ultrawide_preset_requests_the_any_resolution_patches_at_launch() {
        let def = SETTINGS.iter().find(|s| s.key == "resolution").unwrap();
        assert!(def.at_launch());
        assert_eq!(def.env, Some("CLANCY_RESOLUTION"));
        let (w, h) = output_choice(" 3440X1440 ").unwrap();
        assert_eq!((w, h), (3440, 1440));
        assert!(!title_lists(w, h));
        assert_eq!(ui_plane(w, h), (5160, 2160));
    }

    #[test]
    fn native_mode_and_series_s_help_fit_the_menu() {
        let mode = SETTINGS.iter().find(|s| s.key == "upscaler_mode").unwrap();
        assert!(lines(mode.about, 74) <= 2);
        for size in ["1920x1080", "2560x1440"] {
            assert!(mode.about.contains(size));
            assert!(output_choice(size).is_some());
        }
        assert!(mode.choices.iter().any(|c| c.text == "native" && c.value == 1.0));
        assert!(mode.choices.iter().any(|c| c.text == "quality" && c.value == 2.0 / 3.0));
    }

    #[test]
    fn panel_scale_is_a_live_picture_setting() {
        let def = SETTINGS.iter().find(|s| s.key == "panel_scale").unwrap();
        assert_eq!(def.page, Page::Picture);
        assert_eq!(def.target, Target::PanelScale);
        assert_eq!(def.target.layer_default(), Some("100%"));
        assert!(!def.target.in_block() && !def.at_launch() && !def.ini_only());
        assert_eq!(def.when, When::Now);
        assert_eq!(def.env, Some("CLANCY_PANEL_SCALE"));
        assert!(def.label.len() < 32 && lines(def.about, 74) <= 2);
        // Each is what it says, from small to large, with the steps of old among them.
        assert!(def.choices.is_sorted_by(|a, b| a.value < b.value));
        for choice in def.choices {
            assert_eq!(choice.text, format!("{:.0}%", choice.value * 100.0));
        }
        for percent in ["50%", "75%", "100%", "125%", "150%", "200%", "250%"] {
            assert!(def.choices.iter().any(|c| c.text == percent), "{percent}");
        }
    }

    #[test]
    fn panel_side_is_a_live_picture_setting_beside_the_size() {
        let at = |key| SETTINGS.iter().position(|s| s.key == key).unwrap();
        assert_eq!(at("panel_side"), at("panel_scale") + 1);
        let def = &SETTINGS[at("panel_side")];
        assert_eq!(def.page, Page::Picture);
        assert_eq!(def.target, Target::PanelSide);
        assert_eq!(def.target.layer_default(), Some("left"));
        assert!(!def.target.in_block() && !def.at_launch() && !def.ini_only());
        assert_eq!(def.when, When::Now);
        assert_eq!(def.env, Some("CLANCY_HUD_SIDE"));
        assert!(def.label.len() < 32 && lines(def.about, 74) <= 2);
        let choices: Vec<_> = def.choices.iter().map(|c| (c.text, c.value)).collect();
        assert_eq!(choices, [("left", 0.0), ("right", 1.0)]);
    }

    #[test]
    fn every_key_is_in_the_table_once() {
        for (n, s) in SETTINGS.iter().enumerate() {
            assert!(SETTINGS[n + 1..].iter().all(|o| o.key != s.key), "{}", s.key);
            if let Some(env) = s.env {
                assert!(SETTINGS[n + 1..].iter().all(|o| o.env != Some(env)), "{env}");
            }
        }
    }

    /// A change of either while the game runs ended it for players.
    #[test]
    fn what_the_game_makes_once_waits_for_the_next_start() {
        for key in ["reflection_quality", "rt_local_shadows"] {
            let s = SETTINGS.iter().find(|s| s.key == key).expect(key);
            assert!(matches!(s.when, When::Start(_)), "{key}");
        }
    }

    #[test]
    fn the_screen_effects_keep_the_titles_look_unless_asked() {
        let keys = ["depth_of_field", "vignette", "aim_vignette", "dark_edges", "heat_haze", "film_grain"];
        for key in keys {
            let s = SETTINGS.iter().find(|s| s.key == key).expect(key);
            assert!(matches!(s.target, Target::ScreenEffect(_)), "{key}");
            assert_eq!(s.page, Page::Picture, "{key}");
            assert_eq!(s.choices, SWITCH, "{key}");
            assert_eq!(s.target.layer_default(), Some("on"), "{key}");
            assert!(!s.target.in_block(), "{key}");
            assert!(!s.at_launch(), "{key}");
            // (The one of them that is a jump in the engine's code is changed before that runs.)
            assert_eq!(matches!(s.when, When::Start(_)), key == "aim_vignette", "{key}");
            assert_eq!(s.env, Some(format!("CLANCY_{}", key.to_ascii_uppercase()).as_str()), "{key}");
            assert!(lines(s.about, 74) <= 2, "{key}: {}", s.about);
        }
    }
}
