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

/// What an option sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// A field of the title's settings block, at this offset.
    Field { at: usize, kind: Kind },
    /// The render size while an upscaler of ours answers the title's, as
    /// a part of the output size (`apps/clancy` `fsr_render_size`).
    UpscalerScale,
    /// The driver's low latency mode (`crate::panels::f1::base::gpu::reflex`): 0 off, 1 on,
    /// 2 on with boost.
    Reflex,
    /// The low latency mode of AMD's driver ([`crate::render::antilag`]).
    AntiLag,
    /// Which of FSR 4's models runs.
    Fsr4Model,
    FsrRayRegen,
    /// A filter of the finished picture.
    Filter(clancy_native_game::settings::Filter),
    /// The pause menu and the map at 60 frames a second under a lower limit: 0 off, 1 on.
    FastMenus,
    /// Fewer points that flash in reflections: 0 off, 1 on.
    ReflectionSparkles,
    /// Reflections for every pixel: 0 off, 1 on.
    FullReflections,
    /// What answers the title's upscaler (`crate::panels::f1::base::gpu::dlss`): 0 the
    /// title's own, 1 DLSS, 2 FSR.
    Upscaler,
    /// The upscaled picture's sharpening (`crate::panels::f1::base::gpu::sharpen`): 0 off
    /// to 1.
    Sharpening,
    /// Live exposure brightness offset in EV (`crate::panels::f1::base::gpu::planes`): -2.0 to +2.0.
    Exposure,
    /// How warm the finished picture is: -1 (blue) to 1 (yellow).
    Warmth,
    HudPlacement,
    HudScale,
    /// The pictures frame generation makes to each of the title's frames
    /// (`crate::panels::f1::base::gpu::dlssfg`): 0 none, 1 to 5.
    FrameGeneration,
    /// What generates them (`crate::panels::f1::base::gpu::dlssfg`): 1 DLSS, 2 FSR.
    FrameGenerator,
    /// Fewer of the title's frames where the finished ones, generated ones too, would be more than the screen shows: 0 off, 1 on.
    UnderScreen,
    /// Textures loaded for the screen's size and at every speed: 0 as the engine does it, 1 so.
    SharperTextures,
    /// The levels below the title's choice every streamed texture is asked
    /// for (`crate::panels::f1::base::gpu::cardmem` `ask_texture_drop`): 0 to 2.
    TextureDetail,
    /// Opt-in NVAPI CPU-Visible VRAM (CVV) for NVIDIA GPUs with Resizable BAR /
    /// expanded BAR1 (> 256 MiB) when D3D12 `GPU_UPLOAD` is unavailable: 0 off, 1 on.
    NvapiCvv,
    /// NVIDIA Reflex 2 Frame Warp (`crate::panels::f1::base::gpu::dlss::framewarp`): 0 off, 1 on.
    FrameWarp,
    /// The most Frame Warp turns a picture, degrees (`crate::panels::f1::base::gpu::dlss::framewarp::set_reach`).
    FrameWarpReach,
    /// The title's first-person view (`clancy_hle::firstperson`): 0 off,
    /// 1 on.
    FirstPerson,
    /// Display language for the layer's menu, overlay and advisor
    /// (`crate::panels::f1::base::core::i18n`): index into `LANGUAGE_TAGS`, or `None` for auto.
    Language,
    /// A size, two u32 fields of the title's settings block: the width at
    /// `width_at`, the height at `height_at`. Its choices' values are
    /// [`size`]'s.
    OutputSize { width_at: usize, height_at: usize },
    /// The share of people walking about and at scenario points the title
    /// spawns (`clancy_hle::population`): 0 to 1.5, 1 the title's own.
    CrowdDensity,
    /// The share of vehicles on the roads and parked the title spawns
    /// (`clancy_hle::population`): 0 to 1.5, 1 the title's own.
    TrafficDensity,
    /// How far cars keep their detail (`crate::engine::car_detail` of `clancy-native-pc`), as a share of the title's own: 0.1 to 1.5.
    CarDetailDistance,
    /// How far detail reaches, as a share of the title's own: 0.2 to 1.5,
    /// 1 the title's own. Not a field of its own: it scales the fields
    /// [`DRAW_DISTANCE_KEYS`] name from the title's values
    /// ([`draw_distance_value`]), in the settings block like a field.
    DrawDistance,
    /// An option only this program has; with what it is by itself.
    Other(&'static str),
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
            Target::Reflex | Target::AntiLag => Some("on"),
            Target::Fsr4Model => Some("AMD's own pick"),
            Target::FullReflections | Target::ReflectionSparkles | Target::FastMenus | Target::FsrRayRegen => Some("off"),
            Target::Filter(of) => Some(of.usual()),
            Target::FrameGeneration => Some("off"),
            // (No other generator is in this program.)
            Target::FrameGenerator => Some("dlss"),
            Target::UnderScreen | Target::SharperTextures => Some("off"),
            Target::TextureDetail => Some("full"),
            Target::NvapiCvv => Some("off"),
            Target::FrameWarp => Some("off"),
            Target::FrameWarpReach => Some("1.9°"),
            Target::Language => Some("auto"),
            Target::FirstPerson => Some("off"),
            Target::CrowdDensity | Target::TrafficDensity | Target::CarDetailDistance | Target::DrawDistance => Some("100%"),
            Target::Other(usual) => Some(usual),
        }
    }

    /// Whether it sets fields of the title's settings block (else it is one
    /// of the layer's own options).
    pub const fn in_block(self) -> bool {
        match self {
            Target::Field { .. } | Target::OutputSize { .. } | Target::DrawDistance => true,
            Target::UpscalerScale
            | Target::Reflex
            | Target::AntiLag
            | Target::Fsr4Model
            | Target::FsrRayRegen
            | Target::FullReflections
            | Target::FastMenus
            | Target::ReflectionSparkles
            | Target::Filter(_)
            | Target::Upscaler
            | Target::Sharpening
            | Target::HudPlacement
            | Target::HudScale
            | Target::Exposure
            | Target::Warmth
            | Target::FrameGeneration
            | Target::FrameGenerator
            | Target::UnderScreen
            | Target::SharperTextures
            | Target::TextureDetail
            | Target::NvapiCvv
            | Target::FrameWarp
            | Target::FrameWarpReach
            | Target::FirstPerson
            | Target::Language
            | Target::CrowdDensity
            | Target::TrafficDensity
            | Target::CarDetailDistance
            | Target::Other(_) => false,
        }
    }
}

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
    /// At the next start, for the reason given: the field's only reader
    /// runs once.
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
    /// The file's key (ours, not the title's).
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

const fn c(text: &'static str, value: f64) -> Choice {
    Choice { text, value }
}

const SWITCH: &[Choice] = &[c("off", 0.0), c("on", 1.0)];
/// The title's quality levels (its enum table 0x146D70D18 also has
/// Custom 4 and Special 5, which are not offered).
const QUALITY: &[Choice] = &[c("low", 0.0), c("medium", 1.0), c("high", 2.0), c("ultra", 3.0)];
/// The crowd and traffic densities offered: none at all up to half again
/// the title's own, finer below 100% where the CPU is saved.
const CAR_DETAIL: &[Choice] = &[c("12.5%", 0.125), c("25%", 0.25), c("37.5%", 0.375), c("50%", 0.5), c("62.5%", 0.625), c("75%", 0.75), c("100%", 1.0), c("125%", 1.25), c("150%", 1.5)];

const DENSITY: &[Choice] = &[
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

/// The draw distances offered: a fifth of the title's own up to half again.
const DRAW_DISTANCE: &[Choice] = &[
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

/// The options the draw distance scales together: how far objects and grass
/// keep their detail, and the size under which small objects are not drawn.
/// One of them set in the file (or its variable) keeps its own value.
pub const DRAW_DISTANCE_KEYS: [&str; 3] = ["object_detail_distance", "grass_lod", "small_cull_threshold"];

/// The value option `key` takes at draw distance `scale` from the title's
/// own `base`; `None` for an option the draw distance does not scale.
///
/// Object and grass detail distances are multiplied by the scale, held to
/// 0.15 and 0.10 at least (nearer than that the title pops whole objects and
/// lawns in at the camera) and 4 at most (the most the title's own menu
/// offers). A title value of 0 or less is a switch, not a distance, and
/// stays. Below 100% the small object cull size grows as the scale shrinks
/// (divided by it, 4 at most): fewer small objects are drawn, which is
/// where the CPU's draw calls go; where the title culls none (0), the size
/// starts from 2.5 times what the scale takes off. At 100% and above the
/// title's cull size stays: drawing smaller objects than the title chose
/// costs much and adds little.
pub fn draw_distance_value(key: &str, base: f64, scale: f64) -> Option<f64> {
    let distance = |least: f64| if base > 0.0 { (base * scale).clamp(least, 4.0) } else { base };
    match key {
        "object_detail_distance" => Some(distance(0.15)),
        "grass_lod" => Some(distance(0.10)),
        "small_cull_threshold" => Some(if scale >= 1.0 {
            base
        } else if base > 0.0 {
            (base / scale).min(4.0)
        } else {
            ((1.0 - scale) * 2.5).clamp(0.0, 4.0)
        }),
        _ => None,
    }
}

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

/// Keys of options renamed so that the file's key spells the menu's label
/// (old key, current key). A settings file with an old key still loads: the
/// line is read, and saved again, under the current key.
pub const RENAMED_KEYS: &[(&str, &str)] = &[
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

/// Every option, in the order of the file and the menu. Left out of the
/// title's graphics, advanced graphics and video parts: what the layer's
/// presentation decides on this host (adapter and output, the other
/// resolutions, refresh rate, the window, triple buffering) and the HDR
/// fields (the layer's swap chain is not an HDR one).
const CLANCYS: &[Setting] = &[
    Setting {
        key: "language",
        page: Page::Picture,
        label: "Language",
        about: "Display language for the menu, performance overlay and advisor. Takes effect immediately.",
        target: Target::Language,
        choices: &[
            c("en", 0.0),
            c("de", 1.0),
            c("fr", 2.0),
            c("pl", 3.0),
            c("tr", 4.0),
            c("zh-CN", 5.0),
            c("zh-TW", 6.0),
            c("es", 7.0),
            c("pt-BR", 8.0),
            c("ru", 9.0),
            c("it", 10.0),
            c("cs", 11.0),
        ],
        when: When::Now,
        env: Some("CLANCY_LANGUAGE"),
    },
    Setting {
        key: "resolution",
        page: Page::Picture,
        label: "Resolution",
        about: "Output size the title renders at: its window, its back buffers and the targets sized from the output (the render size is a part of it).",
        // video.resolutionFullscreen: frame_settings_fill_device_cfg copies
        // it into the device config and takes the mode of that size from
        // the title's own fixed list (these five sizes; one not in it
        // becomes a listed one there, while the frame resets take the
        // setting as it is). rdev_init makes the window and the back
        // buffers at the config's size, once; nothing makes the back
        // buffers again for a changed size.
        target: Target::OutputSize { width_at: 0x654, height_at: 0x658 },
        choices: &[
            c("5120x2160", size(5120, 2160)),
            c("3840x2160", size(3840, 2160)),
            c("5120x1440", size(5120, 1440)),
            c("3840x1080", size(3840, 1080)),
            c("3840x1600", size(3840, 1600)),
            c("3440x1440", size(3440, 1440)),
            c("2560x1600", size(2560, 1600)),
            c("2560x1440", size(2560, 1440)),
            c("2560x1080", size(2560, 1080)),
            c("1920x1200", size(1920, 1200)),
            c("1920x1080", size(1920, 1080)),
            c("1664x936", size(1664, 936)),
            c("1600x900", size(1600, 900)),
            c("1280x720", size(1280, 720)),
        ],
        when: When::Start("the title makes its window and back buffers at this size once, at start"),
        env: Some("CLANCY_RESOLUTION"),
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
        // Above the console's 30, 40 and 60: 120, 144 and 240, and "unlimited", 1000 (a frame
        // interval of a millisecond, which no frame gets under; the title divides by the
        // value, so 0 is not one). The game clock's least step follows the cap, so the title
        // keeps time at any of them.
        choices: &[
            c("20", 20.0),
            c("25", 25.0),
            c("30", 30.0),
            c("40", 40.0),
            c("50", 50.0),
            c("60", 60.0),
            // (A little under 120, 144, 165 and 240 Hz, for monitors that follow the frames: they tear above their own rate.)
            c("116", 116.0),
            c("120", 120.0),
            c("138", 138.0),
            c("144", 144.0),
            c("158", 158.0),
            c("165", 165.0),
            c("224", 224.0),
            c("240", 240.0),
            c("unlimited", 1000.0),
        ],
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
        about: "What upscales the picture: NVIDIA DLSS (RTX cards), AMD FSR (FSR 4 where the card has it, else FSR 3.1) or Intel XeSS (any card). Off: the game's own upscaler, by the render scale.",
        target: Target::Upscaler,
        choices: &[c("off", 0.0), c("dlss", 1.0), c("fsr", 2.0), c("dittosr", 3.0), c("xess", 4.0)],
        when: When::Reset,
        env: Some("CLANCY_UPSCALER"),
    },
    Setting {
        key: "upscaler_mode",
        page: Page::Picture,
        label: "Upscaler mode",
        about: "Render size while DLSS or FSR upscales, each side as a part of the output's: native 1 (anti-aliasing alone), ultra quality 0.77, quality 0.667, balanced 0.58, performance 0.5, ultra performance 0.333, to the nearest multiple of 16 pixels.",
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
        about: "Sharpening of the upscaled picture: FSR's own under FSR, NVIDIA Image Scaling's under DLSS, none with the title's own upscaler. The title's own sharpening never runs with an upscaler.",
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
        key: "hud_placement",
        page: Page::Picture,
        label: "HUD placement",
        about: "Experimental radar placement on native ultrawide output.",
        target: Target::HudPlacement,
        choices: &[c("centered", 0.0), c("screen edges", 1.0)],
        when: When::Now,
        env: Some("CLANCY_HUD_PLACEMENT"),
    },
    Setting {
        key: "hud_scale",
        page: Page::Picture,
        label: "HUD scale",
        about: "Experimental radar size, anchored at the bottom left.",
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
        target: Target::Filter(clancy_native_game::settings::Filter::Cine),
        choices: &[c("off", 0.0), c("0.25", 0.25), c("0.5", 0.5), c("0.75", 0.75), c("1", 1.0)],
        when: When::Now,
        env: Some("CLANCY_COLOR_CINE"),
    },
    Setting {
        key: "color_saturation",
        page: Page::Picture,
        label: "Saturation",
        about: "To the left, paler colors, down to black and white; to the right, more vivid ones.",
        target: Target::Filter(clancy_native_game::settings::Filter::Saturation),
        choices: &[c("0.0", 0.0), c("0.1", 0.1), c("0.2", 0.2), c("0.3", 0.3), c("0.4", 0.4), c("0.5", 0.5), c("0.6", 0.6), c("0.7", 0.7), c("0.8", 0.8), c("0.9", 0.9), c("1.0", 1.0), c("1.1", 1.1), c("1.2", 1.2), c("1.3", 1.3), c("1.4", 1.4), c("1.5", 1.5)],
        when: When::Now,
        env: Some("CLANCY_COLOR_SATURATION"),
    },
    Setting {
        key: "color_contrast",
        page: Page::Picture,
        label: "Contrast",
        about: "To the left, a flatter picture; to the right, darker shadows and brighter lights.",
        target: Target::Filter(clancy_native_game::settings::Filter::Contrast),
        choices: &[c("0.5", 0.5), c("0.6", 0.6), c("0.7", 0.7), c("0.8", 0.8), c("0.9", 0.9), c("1.0", 1.0), c("1.1", 1.1), c("1.2", 1.2), c("1.3", 1.3), c("1.4", 1.4), c("1.5", 1.5)],
        when: When::Now,
        env: Some("CLANCY_COLOR_CONTRAST"),
    },
    Setting {
        key: "color_tint",
        page: Page::Picture,
        label: "Tint color",
        about: "The color laid over the picture.",
        target: Target::Filter(clancy_native_game::settings::Filter::TintHue),
        choices: &[c("red", 0.0), c("orange", 30.0), c("gold", 50.0), c("green", 120.0), c("teal", 180.0), c("blue", 215.0), c("violet", 275.0), c("rose", 330.0)],
        when: When::Now,
        env: Some("CLANCY_COLOR_TINT"),
    },
    Setting {
        key: "color_tint_strength",
        page: Page::Picture,
        label: "Tint strength",
        about: "How much of the tint goes into the picture.",
        target: Target::Filter(clancy_native_game::settings::Filter::TintStrength),
        choices: &[c("off", 0.0), c("0.1", 0.1), c("0.2", 0.2), c("0.3", 0.3), c("0.4", 0.4), c("0.5", 0.5), c("0.6", 0.6), c("0.7", 0.7), c("0.8", 0.8), c("0.9", 0.9), c("1", 1.0)],
        when: When::Now,
        env: Some("CLANCY_COLOR_TINT_STRENGTH"),
    },
    Setting {
        key: "color_two_strip",
        page: Page::Picture,
        label: "Early color film",
        about: "Like the first color films: skin and reds turn orange, sky and leaves blue-green.",
        target: Target::Filter(clancy_native_game::settings::Filter::TwoStrip),
        choices: &[c("off", 0.0), c("0.1", 0.1), c("0.2", 0.2), c("0.3", 0.3), c("0.4", 0.4), c("0.5", 0.5), c("0.6", 0.6), c("0.7", 0.7), c("0.8", 0.8), c("0.9", 0.9), c("1", 1.0)],
        when: When::Now,
        env: Some("CLANCY_COLOR_TWO_STRIP"),
    },
    Setting {
        key: "color_split",
        page: Page::Picture,
        label: "Shadow and light tint",
        about: "Tints the dark parts and the bright parts, each in a color of its own: the two rows below.",
        target: Target::Filter(clancy_native_game::settings::Filter::Split),
        choices: &[c("off", 0.0), c("0.1", 0.1), c("0.2", 0.2), c("0.3", 0.3), c("0.4", 0.4), c("0.5", 0.5), c("0.6", 0.6), c("0.7", 0.7), c("0.8", 0.8), c("0.9", 0.9), c("1", 1.0)],
        when: When::Now,
        env: Some("CLANCY_COLOR_SPLIT"),
    },
    Setting {
        key: "color_shadow_tint",
        page: Page::Picture,
        label: "Shadows' color",
        about: "The color the dark parts take.",
        target: Target::Filter(clancy_native_game::settings::Filter::ShadowHue),
        choices: &[c("red", 0.0), c("orange", 30.0), c("gold", 50.0), c("green", 120.0), c("teal", 180.0), c("blue", 215.0), c("violet", 275.0), c("rose", 330.0)],
        when: When::Now,
        env: Some("CLANCY_COLOR_SHADOW_TINT"),
    },
    Setting {
        key: "color_light_tint",
        page: Page::Picture,
        label: "Lights' color",
        about: "The color the bright parts take.",
        target: Target::Filter(clancy_native_game::settings::Filter::LightHue),
        choices: &[c("red", 0.0), c("orange", 30.0), c("gold", 50.0), c("green", 120.0), c("teal", 180.0), c("blue", 215.0), c("violet", 275.0), c("rose", 330.0)],
        when: When::Now,
        env: Some("CLANCY_COLOR_LIGHT_TINT"),
    },
    Setting {
        key: "color_neutral_greys",
        page: Page::Picture,
        label: "Grays without pink",
        about: "Takes the pink out of roads, pavements and light walls, and leaves the other colors alone.",
        target: Target::Filter(clancy_native_game::settings::Filter::NeutralGreys),
        choices: &[c("off", 0.0), c("0.1", 0.1), c("0.2", 0.2), c("0.3", 0.3), c("0.4", 0.4), c("0.5", 0.5), c("0.6", 0.6), c("0.7", 0.7), c("0.8", 0.8), c("0.9", 0.9), c("1", 1.0)],
        when: When::Now,
        env: Some("CLANCY_COLOR_NEUTRAL_GREYS"),
    },
    Setting {
        key: "color_clarity",
        page: Page::Picture,
        label: "Clarity",
        about: "Brings out the relief: walls, leaves, faces.",
        target: Target::Filter(clancy_native_game::settings::Filter::Clarity),
        choices: &[c("off", 0.0), c("0.1", 0.1), c("0.2", 0.2), c("0.3", 0.3), c("0.4", 0.4), c("0.5", 0.5), c("0.6", 0.6), c("0.7", 0.7), c("0.8", 0.8), c("0.9", 0.9), c("1", 1.0)],
        when: When::Now,
        env: Some("CLANCY_COLOR_CLARITY"),
    },
    Setting {
        key: "color_sharpness",
        page: Page::Picture,
        label: "Final sharpness",
        about: "Sharpens the finished picture. It adds to the upscaler's sharpening: one of the two is enough.",
        target: Target::Filter(clancy_native_game::settings::Filter::Sharpness),
        choices: &[c("off", 0.0), c("0.1", 0.1), c("0.2", 0.2), c("0.3", 0.3), c("0.4", 0.4), c("0.5", 0.5), c("0.6", 0.6), c("0.7", 0.7), c("0.8", 0.8), c("0.9", 0.9), c("1", 1.0)],
        when: When::Now,
        env: Some("CLANCY_COLOR_SHARPNESS"),
    },
    Setting {
        key: "color_grain",
        page: Page::Picture,
        label: "Film grain",
        about: "A fine grain over the picture, as on film.",
        target: Target::Filter(clancy_native_game::settings::Filter::Grain),
        choices: &[c("off", 0.0), c("0.1", 0.1), c("0.2", 0.2), c("0.3", 0.3), c("0.4", 0.4), c("0.5", 0.5), c("0.6", 0.6), c("0.7", 0.7), c("0.8", 0.8), c("0.9", 0.9), c("1", 1.0)],
        when: When::Now,
        env: Some("CLANCY_COLOR_GRAIN"),
    },
    Setting {
        key: "color_vignette",
        page: Page::Picture,
        label: "Darker corners",
        about: "Gently darkens the picture towards its corners.",
        target: Target::Filter(clancy_native_game::settings::Filter::Vignette),
        choices: &[c("off", 0.0), c("0.1", 0.1), c("0.2", 0.2), c("0.3", 0.3), c("0.4", 0.4), c("0.5", 0.5), c("0.6", 0.6), c("0.7", 0.7), c("0.8", 0.8), c("0.9", 0.9), c("1", 1.0)],
        when: When::Now,
        env: Some("CLANCY_COLOR_VIGNETTE"),
    },
    Setting {
        key: "exposure",
        page: Page::Picture,
        label: "Exposure (EV)",
        about: "Live brightness offset in EV for the finished picture (-2.0 to +2.0 EV). Works immediately without restarting.",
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
        about: "Pictures generated between the game's frames: with DLSS one to five to each (2x to 6x), as many as the card can; FSR makes one (2x). Needs DLSS or FSR as the upscaler.",
        target: Target::FrameGeneration,
        choices: &[c("off", 0.0), c("2x", 1.0), c("3x", 2.0), c("4x", 3.0), c("5x", 4.0), c("6x", 5.0)],
        when: When::Now,
        env: Some("CLANCY_FRAME_GENERATION"),
    },
    Setting {
        key: "frame_generator",
        page: Page::Picture,
        label: "Frame generator",
        about: "What generates the pictures between the game's frames: NVIDIA's DLSS (RTX 40 and 50), AMD's FSR (2x, on any card) or Intel's XeSS (2x, on any card).",
        target: Target::FrameGenerator,
        choices: &[c("dlss", 1.0), c("fsr", 2.0), c("mvfg", 3.0), c("ditto", 4.0), c("xess", 5.0)],
        when: When::Now,
        env: Some("CLANCY_FRAME_GENERATOR"),
    },
    Setting {
        key: "stay_under_screen",
        page: Page::Picture,
        label: "Stay under the screen's rate",
        about: "Holds the game back so that the finished frames, generated ones too, stay just under what the screen shows. Never under 30 real ones.",
        target: Target::UnderScreen,
        choices: SWITCH,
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
        about: "The most Frame Warp turns a picture. Up to 1.9° NVIDIA's warp stays clean; more follows fast turns further but can leave holes and grain at the edges of things.",
        target: Target::FrameWarpReach,
        choices: &[c("1.0°", 1.0), c("1.5°", 1.5), c("1.9°", 1.9), c("2.5°", 2.5), c("3.0°", 3.0), c("4.0°", 4.0)],
        when: When::Now,
        env: Some("CLANCY_FRAME_WARP_MAX_DEG"),
    },
    Setting {
        key: "sharper_textures",
        page: Page::Picture,
        label: "Sharper textures",
        about: "Loads textures for the size of the screen, not of the smaller picture an upscaler starts from, and no longer holds them back at high speed. Takes more memory on the card.",
        target: Target::SharperTextures,
        choices: SWITCH,
        when: When::Now,
        env: None,
    },
    Setting {
        key: "texture_detail",
        page: Page::Picture,
        label: "Texture detail",
        about: "Streamed textures one or two levels coarser than the title asks for, at every distance (textures the title loads whole with their object, often close-up props and characters, keep every level): each level down takes about three quarters off the nearest textures' memory on the card. For a card whose memory fills (the VRAM row of the panel, F9).",
        target: Target::TextureDetail,
        choices: &[c("full", 0.0), c("1 level down", 1.0), c("2 levels down", 2.0)],
        when: When::Now,
        env: Some("CLANCY_TEXTURE_DETAIL"),
    },
    Setting {
        key: "nvapi_cvv",
        page: Page::Picture,
        label: "NVAPI CPU-Visible VRAM (CVV)",
        about: "Only for NVIDIA cards with Resizable BAR on. Lets the processor write straight into the card's memory through NVIDIA's driver where Windows doesn't offer that: on Windows older than 11 24H2, or for a card Windows leaves out, such as an RTX 20. Does nothing where Windows already offers it. Off by default; takes effect at the next start.",
        target: Target::NvapiCvv,
        choices: &[c("off", 0.0), c("on", 1.0)],
        when: When::Start("host GPU upload buffers are chosen once at device startup"),
        env: Some("CLANCY_CVV"),
    },
    Setting {
        key: "first_person",
        page: Page::Picture,
        label: "First-person view",
        about: "The view from the character's eyes, on foot and driving (the title has it, no control of its reaches it). F7 switches it too. Game build b99f876b only.",
        target: Target::FirstPerson,
        choices: SWITCH,
        when: When::Now,
        env: Some("CLANCY_FIRST_PERSON"),
    },
    Setting {
        key: "crowd_density",
        page: Page::Picture,
        label: "Crowd density",
        about: "How many people walk the streets and sit at benches and stalls, as a share of the title's own (0% to 150%). Fewer people take load off the CPU in busy streets. Applies at once to the people who come next; those already there stay until they leave. Game build b99f876b only.",
        target: Target::CrowdDensity,
        choices: DENSITY,
        when: When::Now,
        env: Some("CLANCY_CROWD_DENSITY"),
    },
    Setting {
        key: "traffic_density",
        page: Page::Picture,
        label: "Traffic density",
        about: "How many vehicles drive the roads and stand parked, as a share of the title's own (0% to 150%). Fewer vehicles take load off the CPU in busy streets. Applies at once to the vehicles that come next; those already there stay until they leave. Game build b99f876b only.",
        target: Target::TrafficDensity,
        choices: DENSITY,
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
        key: "draw_distance",
        page: Page::Picture,
        label: "Draw distance",
        about: "How far objects and grass keep their detail, as a share of the title's own (20% to 150%); below 100% small objects also stop being drawn sooner, which takes load off the CPU. Scales object detail distance, grass detail distance and small object cull size together; one of those set by hand keeps its own value.",
        target: Target::DrawDistance,
        choices: DRAW_DISTANCE,
        when: When::Now,
        env: Some("CLANCY_DRAW_DISTANCE"),
    },
    Setting {
        key: "scaling_mode",
        page: Page::Picture,
        label: "Render scale (title's)",
        about: "The title's own render size as a part of the output size; while DLSS or FSR upscales its size is used instead.",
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
        when: When::Reset,
        env: None,
    },
    Setting {
        key: "taa",
        page: Page::Picture,
        label: "Temporal anti-aliasing",
        about: "The title's temporal anti-aliasing: 0 turns it off, but only while the upscaler is off: under DLSS and FSR the title's own value stays, because leaves would flicker without it.",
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
        about: "Display refreshes a frame; it sets the frame rate only while the frame-rate cap is 0.",
        // video.vSync: frame_settings_target_fps.
        target: field(0x664, Kind::U32),
        choices: &[c("1", 1.0), c("2", 2.0), c("3", 3.0), c("4", 4.0)],
        when: When::Reset,
        env: None,
    },
    untested("desired_fps", "Desired frame rate", "A frame rate the title keeps beside the cap; no reader of it was found.", 0x49c, Kind::U32, &[c("30", 30.0), c("40", 40.0), c("60", 60.0)], When::Now),
    untested("directional_shadow_quality", "Sun shadow quality", "Quality of the sun's shadows.", 0x4a0, Kind::I32, QUALITY, When::Reset),
    untested("global_illumination_quality", "Global illumination quality", "Quality of the global illumination.", 0x4a8, Kind::I32, QUALITY, When::Reset),
    untested("graphics_quality_preset", "Graphics quality preset", "The title's graphics preset number; no reader of it was found.", 0x4ac, Kind::F32, &[c("0", 0.0), c("1", 1.0), c("2", 2.0), c("3", 3.0)], When::Now),
    untested("lighting_quality", "Lighting quality", "Quality of the lighting.", 0x4b4, Kind::I32, QUALITY, When::Now),
    untested("local_shadow_quality", "Local shadow quality", "Quality of the shadows of local lights.", 0x4b8, Kind::I32, QUALITY, When::Reset),
    untested("mirror_quality", "Mirror quality", "Quality of mirror reflections.", 0x4bc, Kind::I32, QUALITY, When::Reset),
    untested("particle_quality", "Particle quality", "Quality of particles.", 0x4c0, Kind::I32, QUALITY, When::Now),
    untested("reflection_quality", "Reflection quality", "Quality of reflections. With Ray Reconstruction: full-grid per-pixel adaptive rays (low 1/16-1/4, medium 1/8-1/2 with 1/4 glass, high 1/4-1, ultra all).", 0x4c4, Kind::I32, QUALITY, When::Reset),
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
];

/// Every option of the menu's first pages, in Clancy's order: of those this program has too the choices are the ones it has, and what only it has
/// comes last on its page.
pub static SETTINGS: std::sync::LazyLock<Vec<Setting>> = std::sync::LazyLock::new(|| {
    use clancy_native_game::settings as ours;
    let choices = |of: &ours::Setting| -> &'static [Choice] { of.choices.iter().map(|c| Choice { text: c.text, value: c.value }).collect::<Vec<_>>().leak() };
    let when = |of: &ours::Setting| match of.when {
        ours::When::Now => When::Now,
        ours::When::Reset => When::Reset,
        ours::When::Start(why) => When::Start(why),
    };
    let mut all: Vec<Setting> = CLANCYS
        .iter()
        .map(|&s| match ours::SETTINGS.iter().find(|o| o.key == s.key) {
            Some(o) => Setting { choices: choices(o), when: when(o), env: o.env, ..s },
            None => s,
        })
        .collect();
    for o in ours::SETTINGS {
        if all.iter().any(|s| s.key == o.key) || super::ours::has_row(o.key) {
            continue;
        }
        let page = match o.page {
            ours::Page::Picture => Page::Picture,
            ours::Page::Untested => Page::Untested,
        };
        let new = Setting {
            key: o.key,
            page,
            label: o.label,
            about: o.about,
            target: Target::Other(o.target.layer_default().unwrap_or("the game's own")),
            choices: choices(o),
            when: when(o),
            env: o.env,
        };
        let at = all.iter().rposition(|s| s.page == page).map_or(all.len(), |last| last + 1);
        all.insert(at, new);
    }
    all
});

#[cfg(test)]
mod unsaid {
    #[test]
    fn the_engine_s_part_takes_every_size_f1_offers() {
        let row = super::SETTINGS.iter().find(|s| s.key == "resolution").unwrap();
        for c in row.choices {
            let (w, h) = c.text.split_once('x').unwrap();
            assert_eq!(clancy_native_game::settings::output_choice(c.text), Some((w.parse().unwrap(), h.parse().unwrap())));
        }
    }

    /// What F1 names of the picture's light, rate and textures is what the program takes, with the same value.
    #[test]
    fn the_picture_s_light_has_the_same_steps_in_both_tables() {
        for key in ["exposure", "color_temperature", "stay_under_screen", "sharper_textures"] {
            let row = super::SETTINGS.iter().find(|s| s.key == key).unwrap();
            let program = clancy_native_game::settings::SETTINGS.iter().find(|s| s.key == key).unwrap();
            for c in row.choices {
                let pick = crate::settings::named(key, c.text).unwrap().unwrap_or_else(|| panic!("{key} = {}", c.text));
                assert_eq!(program.choices[pick].value, c.value, "{key} = {}", c.text);
            }
        }
    }

    /// F1 has a table of its own beside the program's.
    #[test]
    fn what_the_upscaler_draws_unasked_is_what_f1_names() {
        let row = super::SETTINGS.iter().find(|s| s.key == "upscaler_mode").unwrap();
        let named = row.target.layer_default().and_then(|name| row.choices.iter().find(|c| c.text == name)).unwrap();
        assert!((named.value - crate::render::upscaler::part_unsaid()).abs() < 1e-6);
        let row = super::SETTINGS.iter().find(|s| s.key == "upscaler_sharpening").unwrap();
        let named = row.target.layer_default().and_then(|name| row.choices.iter().find(|c| c.text == name)).unwrap();
        assert!((named.value - f64::from(crate::render::sharpen::USUAL)).abs() < 1e-6);
    }
}
