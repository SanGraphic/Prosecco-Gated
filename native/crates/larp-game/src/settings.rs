//! The title's graphics settings the layer offers the player (the
//! settings file and the menu over the game):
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

/// What an option sets. (First Tequila's, then those of this program alone.)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// A field of the title's settings block, at this offset.
    Field { at: usize, kind: Kind },
    /// The render size while an upscaler of ours answers the title's, as
    /// a part of the output size (`apps/larp` `fsr_render_size`).
    UpscalerScale,
    /// The driver's low latency mode (`larp_gpu::reflex`): 0 off, 1 on,
    /// 2 on with boost.
    Reflex,
    /// Native experimental Frame Warp & Async Reprojection (`larp_gpu::framewarp`):
    /// 0 off (default), 1 auto (NVIDIA Reflex 2 / Native), 2 nvidia, 3 native, 4 async.
    FrameWarp,
    /// How far that turns a picture at the most, in degrees.
    FrameWarpReach,
    /// What answers the title's upscaler (`larp_gpu::dlss`): 0 the
    /// title's own, 1 DLSS, 2 FSR.
    Upscaler,
    /// The upscaled picture's sharpening (`larp_gpu::sharpen`): 0 off
    /// to 1.
    Sharpening,
    /// How much brighter or darker the finished picture is under the interface, in EV: -2 to 2.
    Exposure,
    /// Where the radar lies on a picture wider than the interface: 0 in the interface's corner, 1 in the picture's.
    HudPlacement,
    /// How large the radar is: 0.5 to 1.5 of its usual size.
    HudScale,
    /// Memory of the card's the processor writes, from NVIDIA's driver where Windows has none: 0 off, 1 on.
    NvapiCvv,
    /// Which sharpening filter runs on DLSS output (`larp_gpu::sharpen`):
    /// 0 AMD RCAS (default), 1 AMD CAS.
    Sharpener,
    /// DLSS Ray Reconstruction: 0 off, 1 on.
    RayReconstruction,
    /// DLSS's model, as NGX's number for it (11 K, 13 M); not chosen: M, and K at the full size.
    DlssPreset,
    /// Ray Reconstruction's (4 D, 5 E); not chosen: the library's own choice.
    RrPreset,
    /// The player's own build of FSR 4's upscaler in the place of AMD's: 0 off, 1 on.
    Fsr4Int8,
    /// DLSS 5 neural rendering on the finished picture
    /// (`larp_gpu::dlss::nr`, experimental): 0 off, 1 on.
    NeuralRendering,
    /// The size its model works at, each side as a part of the picture's
    /// (`larp_gpu::dlss::nr::ask_scale`): 1, 0.75 or 0.5.
    NeuralRenderingScale,
    /// The pictures frame generation makes to each of the title's frames
    /// (`larp_gpu::dlssfg`): 0 none, 1 to 5.
    FrameGeneration,
    /// What generates them (`larp_gpu::dlssfg`): 1 DLSS, 2 FSR.
    FrameGenerator,
    /// Ray Reconstruction works on light that is not filtered yet: 0 off, 1 on. (Nothing here for it: the row is not shown.)
    BeerRr,
    /// How bright the interface's white is on an HDR10 output, in nits.
    HdrPaperWhite,
    /// Rain under roofs (`tequila-pc` `engine::rain`): 0 as the title has it, 1 kept out; not chosen: as the launcher says.
    RainFix,
    /// When warnings lie over the game: 0 never, 1 when they are due, 2 always.
    PerfAlerts,
    /// How dense the panels' background is, as a part.
    PanelOpacity,
    /// The levels below the title's choice every streamed texture is asked
    /// for (`larp_gpu::cardmem` `ask_texture_drop`): 0 to 2.
    TextureDetail,
    /// The title's first-person camera: 0 off, 1 on.
    FirstPerson,
    /// Horizontal field of view in whole degrees at 16:9. Default leaves the camera alone.
    FirstPersonFov,
    /// One of the title's screen effects ([`ScreenEffect`]): 0 left out, 1 kept (the
    /// title's own look).
    ScreenEffect(ScreenEffect),
    /// How much of the darker screen edges and of the overlay there is, 0 to 1. Default (or less than 0) leaves it to their own options.
    Darkening,
    /// Something of the light ([`Light`]).
    Light(Light),
    /// What is added to the texture level of every sampler of surfaces: levels, or one of [`MIP_AUTO`], [`MIP_AUTO_SOFT`] and [`MIP_STABLE`].
    MipBias,
    /// Which weathers come: 0 as the title has it, 1 with rain that falls, 2 every type in turn.
    WeatherLook,
    /// A size, two u32 fields of the title's settings block: the width at
    /// `width_at`, the height at `height_at`. Its choices' values are
    /// [`size`]'s.
    OutputSize { width_at: usize, height_at: usize },
    /// How the presentation window is shown (`larp_gpu::ask_display_mode`):
    /// 0 windowed, 1 borderless fullscreen (default; Alt+Enter toggles).
    DisplayMode,
    /// HDR10 output (`larp_gpu::hdr::ask_hdr`): 0 off (SDR), 1 on (HDR10).
    Hdr,
    /// Composite draw distance scale (`object_detail_distance`, `grass_lod`, and inverse
    /// `small_cull_threshold` for `< 100%`) applied dynamically to un-overridden fields.
    DrawScale,
    /// Live ambient & scenario pedestrian crowd density multiplier (`larp_hle::population`).
    CrowdDensity,
    /// Live road & parked vehicle traffic density multiplier (`larp_hle::population`).
    TrafficDensity,
    /// F9 performance overlay size relative to the monitor's text scale.
    PanelScale,
    /// Which top corner the F9 performance overlay sits in
    /// (`larp_gpu::overlay::ask_panel_side`): 0 left, 1 right.
    PanelSide,
    /// Something of the PC program's own, around the title ([`Ours`]).
    Ours(Ours),
}

/// What the PC program does for the player around the title. (The keys are those of the source of these rows, see ATTRIBUTION.md.)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ours {
    /// The card to draw with, by its place in the list of them (1 to 4).
    Adapter,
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
    /// Films before the world: 0 all play, 1 those that play once are left out, 2 the others as well.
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
    /// The light of the finished picture on a screen in HDR, times this.
    HdrBrightness,
    /// The most nits the title makes a picture for, whatever the screen says (0: what that says).
    HdrPeak,
    /// Console baseline profile preference (`0` Series S, `1` Series X, `2` PS5 Pro).
    ConsolePreset,
    /// Persisted output resolution selector in F10 Advanced Options (fallback when `LARP_RESOLUTION` is unset).
    OutputResolution,
    /// 3-way window presentation selector (`0` Borderless, `1` Fullscreen, `2` Windowed).
    WindowModeEx,
    /// Simple V-Sync On/Off toggle mapped to `sync_interval`.
    Vsync,
    /// Dynamic/static sampler anisotropic filtering level (`0`, `2`, `4`, `8`, `16`).
    AnisoSamples,
    /// Anisotropic filtering sampler scope (`0` smart, `1` repeating, `2` all, `3` off).
    AnisoScope,
    /// High-resolution / raw RT shadow pass mode (`0` off, `1` sun, `2` both).
    RawShadows,
    /// Live local VRAM headroom cap in MiB (`0` Auto, else `5120..=16384`).
    VramBudgetCap,
    /// RAGE stream pool target override in MiB (`0` Auto, else `2048..=8192`, >= 2000 MB floor).
    StreamPoolBudget,
    /// CPU core & thread placement policy (`0` auto, `1` split, `2` fast, `3` primary, `4` free).
    CpuPlacement,
    /// Retain compiled DX12 pipeline states in RAM (`0` auto, `1` on, `2` off).
    KeepPipelinesInRam,
    /// Asynchronous / non-skip pipeline compilation mode (`0` off/skip-on-miss, `1` on/wait).
    AsyncPipelineCompile,
    /// Swapchain frame generation proxy mode (`0` auto, `1` on, `2` off).
    FgProxy,
    /// In-game language / locale override (`0` auto/system, `1..=12` locale codes).
    GameLanguage,
    /// Live logging of draws skipped due to missing pipelines (`0` off, `1` on).
    SkippedDrawLogging,
    /// Crash stack dump & diagnostics capture on fatal exception (`0` off, `1` on).
    CrashDumpCapture,
    /// Next-start shader cache maintenance action (`0` keep, `1` clear, `2` rebuild).
    ShaderCacheAction,
    /// Settings profile action (`0` keep, `1` 6GB Series S 1:1, `2` reset defaults).
    ImportProfile,
    /// Target monitor index (`0` auto, `1..=4` display number).
    MonitorOutput,
    /// F9 HUD overlay display mode (`0` off, `1` simple, `2` full).
    HudOverlay,
    /// F9 HUD live section: frame-time graph (`0` off, `1` on).
    HudFrameGraph,
    /// F9 HUD live section: CPU/GPU/RAM utilization bars (`0` off, `1` on).
    HudCpuBars,
    /// F9 HUD live section: VRAM pool breakdown (`0` off, `1` on).
    HudVramPools,
    /// F9 HUD live section: loading/storage/bottleneck alerts (`0` off, `1` on).
    HudStorageStats,
    /// F9 HUD live section: runtime pipeline counters (`0` off, `1` on).
    HudPipelineStats,
    /// Windows audio output endpoint index (`0` default, `1..=4`).
    AudioOutput,
    /// Gamepad backend preference (`0` auto, `1` xinput, `2` dualsense-hid, `3` sdl).
    ControllerBackend,
    /// 1:1 raw WM_INPUT mouse aiming (`0` off, `1` on).
    RawMouseInput,
    // ---- Wave D3.7: 9 Assembly-Verified Graphics Sub-Pass Controls ----
    /// Sun shadow cascade resolution (`1` = 1280 Series S, `0` = 1536, `2` = 2048, `3` = 4096).
    SunShadowResolution,
    /// Ray-traced GI screen probe & radiance clipmap resolution (`0` low .. `3` ultra).
    GiResolution,
    /// Ray-traced GI radiance cache refresh rate (`0` every frame, `1` 50%, `2` 25%, `3` fast).
    GiUpdateRate,
    /// Volumetric cloud shadow map width/height (`512`, `768`, `1536`, `2048`).
    CloudShadows,
    /// Render RT reflections at full internal resolution (`0` half-res stock, `1` full-res).
    FullResReflections,
    /// Local light specular highlights inside RT reflections (`0` off, `1` on; live `+0xC2`).
    HighlightsInReflections,
    /// RT reflection spatial/temporal denoiser tier (`0` low, `1` medium, `2` high stock, `3` off).
    RtDenoiserQuality,
    /// Honest 2-tier glass blur & refraction (`0` low/blur off, `2` high/blur on -> `0x4F4`).
    GlassBlurRefraction,
    /// Water wake & tessellation distance (`0` 128m default, `1` 192m, `2` 256m, `3` 256m ultra; RAGE `+0x60c` requires `>= 0`).
    WakeDistance,
}

impl Target {
    /// The text of what the layer does with one of its own options left
    /// at default; `None` for a field of the title's, whose default is the
    /// title's value.
    pub const fn layer_default(self) -> Option<&'static str> {
        match self {
            Target::Field { .. } | Target::OutputSize { .. } => None,
            Target::Upscaler => Some("DLSS where the card has it, else FSR"),
            Target::UpscalerScale => None,
            Target::Sharpening => Some("0.2"),
            Target::Exposure => Some("0.0 EV"),
            Target::HudPlacement => Some("centered"),
            Target::HudScale => Some("100%"),
            Target::RayReconstruction | Target::Fsr4Int8 => Some("off"),
            Target::DlssPreset => Some("m, k on RTX 20 and 30"),
            Target::RrPreset => Some("auto"),
            Target::NeuralRendering => Some("off"),
            Target::NeuralRenderingScale => Some("100%"),
            Target::Sharpener => Some("rcas"),
            Target::Reflex => Some("on"),
            Target::FrameWarp => Some("off"),
            Target::FrameWarpReach => Some("1.9"),
            Target::NvapiCvv => Some("off"),
            Target::FrameGeneration => Some("off"),
            Target::FrameGenerator => Some("DLSS where the card has it, else FSR"),
            Target::TextureDetail => Some("full"),
            Target::FirstPerson => Some("off"),
            Target::FirstPersonFov => Some("game"),
            Target::ScreenEffect(_) => Some("on"),
            Target::Darkening => Some("custom"),
            Target::Light(of) => Some(of.usual()),
            Target::MipBias => Some("stable"),
            Target::WeatherLook => Some("game"),
            Target::DisplayMode => Some("borderless"),
            Target::Hdr => Some("off"),
            Target::DrawScale | Target::CrowdDensity | Target::TrafficDensity | Target::PanelScale => Some("100%"),
            Target::PanelSide => Some("left"),
            Target::BeerRr => Some("off"),
            Target::HdrPaperWhite => Some("150"),
            Target::RainFix => Some("launcher"),
            Target::PerfAlerts => Some("auto"),
            Target::PanelOpacity => Some("80%"),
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
            | Target::FrameWarp
            | Target::FrameWarpReach
            | Target::Upscaler
            | Target::Sharpening
            | Target::Exposure
            | Target::HudPlacement
            | Target::HudScale
            | Target::NvapiCvv
            | Target::Sharpener
            | Target::RayReconstruction
            | Target::DlssPreset
            | Target::RrPreset
            | Target::Fsr4Int8
            | Target::NeuralRendering
            | Target::NeuralRenderingScale
            | Target::FrameGeneration
            | Target::FrameGenerator
            | Target::TextureDetail
            | Target::FirstPerson
            | Target::FirstPersonFov
            | Target::ScreenEffect(_)
            | Target::Darkening
            | Target::Light(_)
            | Target::MipBias
            | Target::WeatherLook
            | Target::DisplayMode
            | Target::Hdr
            | Target::CrowdDensity
            | Target::TrafficDensity
            | Target::PanelScale
            | Target::PanelSide
            | Target::BeerRr
            | Target::HdrPaperWhite
            | Target::RainFix
            | Target::PerfAlerts
            | Target::PanelOpacity
            | Target::Ours(_) => false,
        }
    }
}

impl Ours {
    /// What it is if nothing is chosen.
    pub const fn usual(self) -> &'static str {
        match self {
            Ours::Adapter => "Windows' choice",
            Ours::DarkTitle => "auto",
            Ours::RecordSide
            | Ours::KeepAwake
            | Ours::PauseBars
            | Ours::CutsceneBars
            | Ours::AsyncPipelineCompile
            | Ours::CrashDumpCapture
            | Ours::HudFrameGraph
            | Ours::HudCpuBars
            | Ours::HudVramPools
            | Ours::HudStorageStats
            | Ours::HudPipelineStats
            | Ours::RawMouseInput => "on",
            Ours::AspectRatio => "16:9",
            Ours::PreloadWorkers
            | Ours::VramBudgetCap
            | Ours::StreamPoolBudget
            | Ours::CpuPlacement
            | Ours::KeepPipelinesInRam
            | Ours::FgProxy
            | Ours::GameLanguage
            | Ours::MonitorOutput
            | Ours::ControllerBackend => "auto",
            Ours::HdrBrightness => "1.00x",
            Ours::HdrPeak => "Display",
            Ours::ScreenshotFolder => "tequila",
            Ours::SpeakerVolume => "100%",
            Ours::ConsolePreset => "series-s",
            Ours::OutputResolution => "1920x1080",
            Ours::WindowModeEx => "borderless",
            Ours::AnisoSamples => "16x",
            Ours::AnisoScope => "smart",
            Ours::AudioOutput => "default",
            Ours::ShaderCacheAction | Ours::ImportProfile => "keep",
            Ours::SunShadowResolution => "1280",
            Ours::GiResolution => "medium",
            Ours::GiUpdateRate => "every frame",
            Ours::CloudShadows => "512",
            Ours::RtDenoiserQuality | Ours::GlassBlurRefraction => "high",
            Ours::WakeDistance => "128m",
            Ours::Pace
            | Ours::PauseIdle
            | Ours::SkipIntro
            | Ours::SkipStart
            | Ours::Supersampling
            | Ours::Stretch
            | Ours::Vsync
            | Ours::RawShadows
            | Ours::SkippedDrawLogging
            | Ours::HudOverlay
            | Ours::FullResReflections
            | Ours::HighlightsInReflections => "off",
        }
    }
}

/// One of the title's screen effects the layer can leave out ([`Target::ScreenEffect`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenEffect {
    /// Depth of field: the circle of confusion made 0 (`larp_gpu::shader_cache`).
    DepthOfField,
    /// The vignette of the final composite (`larp_gpu::shader_cache`).
    Vignette,
    /// The darker vignette when aiming or moving fast (`apps/larp` `hooks::aim_vignette`).
    AimVignette,
    /// The screen gradient behind the dark screen edges, in the composite and the
    /// local-exposure grid (`larp_gpu::shader_cache`).
    DarkEdges,
    /// Heat-haze shimmer distortion in `PS_EarlyComposite_HeatHaze_*` and
    /// `CS_*ApplyDiffusionInScattering_HeatHaze` (`larp_gpu::shader_cache`).
    HeatHaze,
    /// The texture the composite blends over the whole screen.
    Overlay,
    /// The flares of the sun and of lamps in the lens.
    LensFlare,
}

/// What an option of [`Target::Light`] is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Light {
    /// Whether rays find anything: 0 off, 1 by the card's ray tracing cores, 2 "software", which is the same here.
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
}

impl Light {
    const fn usual(self) -> &'static str {
        match self {
            Light::Rays => "hardware",
            Light::RaysBuild => "card",
            Light::RaysTriangles | Light::DistantShadows | Light::Water => "on",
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
/// As auto-soft, but only where the title has not asked for finer levels itself.
pub const MIP_STABLE: f64 = 102.0;
/// A numeric offset of zero still uses the secondary sampler bias. "off" leaves the sampler alone.
pub const MIP_ZERO: f64 = 103.0;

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
/// other size of the Resolution option needs `larp-ultrawide`'s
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
/// for the sizes it lists; for any other, the size `larp-ultrawide` lays
/// the UI out at with default HUD scale, including the pause map adjustment
/// at native scale. On Series S the patches set the plane's target to this
/// size while `larp_hle` keeps `uiResolution` at 3840x2160.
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

/// The size a `LARP_RESOLUTION`-style text names, if it is one of the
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
    /// Whether the text in the file means that nothing is chosen.
    pub fn is_default_value(&self, value: &str) -> bool {
        value.eq_ignore_ascii_case("default")
            || (self.target == Target::UpscalerScale && value.eq_ignore_ascii_case("auto"))
    }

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
macro_rules! numbers {
    ($($angle:literal),+ $(,)?) => {
        &[$(c(stringify!($angle), $angle as f64)),+]
    };
}

const SWITCH: &[Choice] = &[c("off", 0.0), c("on", 1.0)];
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
    c("75%", 0.75),
    c("100%", 1.0),
    c("125%", 1.25),
    c("150%", 1.50),
    c("200%", 2.0),
];
const PANEL_OPACITIES: &[Choice] = &[
    c("30%", 0.30),
    c("50%", 0.50),
    c("65%", 0.65),
    c("80%", 0.80),
    c("90%", 0.90),
    c("100%", 1.0),
];
/// `perf_alerts`, in the order the launcher and F10 offer them.
const PERF_ALERTS: &[Choice] = &[c("auto", 1.0), c("always", 2.0), c("off", 0.0)];
/// Nits for the title's HDR peak brightness.
const HDR_PEAKS: &[Choice] = numbers![
    400, 500, 600, 700, 800, 900, 1000, 1100, 1200, 1300, 1400, 1500, 1600, 1700, 1800, 1900, 2000,
    2500, 3000, 4000,
];
/// The title's 0 to 100 HDR sliders, in steps of 5.
const HDR_LEVELS: &[Choice] = numbers![
    0, 5, 10, 15, 20, 25, 30, 35, 40, 45, 50, 55, 60, 65, 70, 75, 80, 85, 90, 95, 100,
];
/// Nits for the interface's white on an HDR10 output (BT.2408 puts it at 203).
const HDR_PAPER_WHITES: &[Choice] = numbers![80, 100, 120, 150, 180, 203, 250, 300, 400, 500];

const MIP_BIASES: &[Choice] = &[
    c("off", 0.0),
    c("stable", MIP_STABLE),
    c("auto", MIP_AUTO),
    c("auto-soft", MIP_AUTO_SOFT),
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

/// Keys other programs that share the file keep there, which this one has nothing for: they stay as they are, and nobody is warned of them.
/// (`bind_` and `macro_`: buttons of the pad.)
pub fn anothers_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    ["pipeline_cache_dir", "keep_graphics_pipelines"].contains(&key.as_str())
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

/// Genuine RAGE graphics pass and quality fields in [`SETTINGS`] that carry a
/// measurable VRAM or GPU pass footprint while preserving 100% native Series S defaults.
pub const PICTURE_RAGE_PASS_KEYS: &[&str] = &[
    "global_illumination_quality",
    "reflection_quality",
    "rt_local_shadows",
    "rt_directional_shadows",
    "rt_dynamic_shadows",
    "rt_lod_light_shadows",
    "bvh_quality",
    "volumetrics_quality",
    "volumetrics_lighting_quality",
    "volumetrics_raymarch_resolution_unclamped",
    "directional_shadow_quality",
    "local_shadow_quality",
    "shadow_soft_shadows",
    "shadow_alpha_shadow_quality",
    "shadow_particle_shadows",
    "shadow_long_shadows",
    "shadow_grass_shadows",
    "subsurface_scatter_quality",
    "water_quality",
    "water_lighting_quality",
    "mirror_quality",
    "ssro_sample_count",
    "texture_streaming_quality",
    "decoration_resolution_shift",
];

/// Whether `key` is a genuine RAGE pass/quality field surfaced for granular control.
pub fn is_rage_pass_cvar(key: &str) -> bool {
    PICTURE_RAGE_PASS_KEYS.contains(&key)
}

/// Wave D3.6: Keys routed to the dedicated F10 `"Advanced Options"` tab (all newly decoded
/// RAGE `0x6F8` `CSettings` fields + engine/memory/display/HUD/input/diagnostics controls).
pub const ADVANCED_OPTIONS_KEYS: &[&str] = &[
    // Wave D3.7: 9 Assembly-Verified Graphics Sub-Pass Controls
    "sun_shadow_resolution",
    "bounced_light_detail",
    "gi_update_rate",
    "cloud_shadows",
    "full_res_reflections",
    "highlights_in_reflections",
    "rt_denoiser_quality",
    "glass_blur_refraction",
    "wake_distance",
    // Decoded RAGE CSettings graphics & sub-pass fields
    "ambient_lighting_quality",
    "hair_quality",
    "particle_lighting_quality",
    "scattering_volume_quality",
    "volumetrics_raymarch_quality",
    "terrain_quality",
    "terrain_shadow_quality",
    "water_reflection_quality",
    "water_refraction_quality",
    "sharpen_enabled",
    "rage_anisotropic_filtering",
    "hdr_filmic_mode",
    "pop_ped_density_tier",
    "pop_vehicle_density_tier",
    "physics_quality",
    "ai_behavior_quality",
    "ai_components_quality",
    "ai_motion_quality",
    "ai_timeslicing_quality",
    "audio_voice_budget",
    "audio_ambisonic_budget",
    "audio_env_groups",
    "audio_env_metrics",
    "audio_low_freq_update",
    // Display / Preset / Texture / Shadows (Bucket A & UX)
    "console_preset",
    "output_resolution",
    "window_mode_ex",
    "monitor_output",
    "vsync",
    "anisotropic_filtering",
    "anisotropic_scope",
    "high_res_shadows",
    // Memory / CPU / Pipeline / FG (Bucket A)
    "vram_budget_cap",
    "stream_pool_budget",
    "cpu_thread_placement",
    "keep_pipelines_in_memory",
    "async_pipeline_compile",
    "fg_proxy",
    // F9 HUD Overlay Controls (Bucket C)
    "hud_overlay",
    "hud_frame_graph",
    "hud_cpu_bars",
    "hud_vram_pools",
    "hud_storage_stats",
    "hud_pipeline_stats",
    // System / Input / Audio / Diagnostics (Bucket A & C)
    "game_language",
    "audio_output_device",
    "controller_backend",
    "raw_mouse_input",
    "skipped_draw_logging",
    "crash_dump_capture",
    "shader_cache_action",
    "settings_profile_action",
];

/// Whether `key` belongs on the F10 `"Advanced Options"` tab.
pub fn is_advanced_option(key: &str) -> bool {
    ADVANCED_OPTIONS_KEYS.contains(&key)
}

/// So many of [`SETTINGS`], the first ones, are Tequila's; those after them only this way to run the game has.
pub const TEQUILAS: usize = 124;

/// Every option, in the order of the file and the menu. Left out of the
/// title's graphics, advanced graphics and video parts: what the layer's
/// presentation decides on this host (adapter and output, the other
/// resolutions, refresh rate, the window, triple buffering) and, of the
/// HDR fields, whether HDR is on (`hdr` decides), the defaults the title's
/// own menu starts from, and the filmic switch.
///
/// Tequila's rows are the truth: they stand first, as `crates/larp-game` of
/// the repository's root has them (a test compares the two). The rows after
/// them are this program's alone.
pub const SETTINGS: &[Setting] = &[
    Setting {
        key: "resolution",
        page: Page::Picture,
        label: "Resolution",
        about: "Output size the title renders at: its window, its back buffers and the targets sized from the output (the render size is a part of it).",
        // video.resolutionFullscreen: frame_settings_fill_device_cfg copies
        // it into the device config and takes the mode of that size from
        // the title's own fixed list ([`TITLE_SIZES`]; one not in it
        // becomes a listed one there, while the frame resets take the
        // setting as it is). rdev_init makes the window and the back
        // buffers at the config's size, once; nothing makes the back
        // buffers again for a changed size. For unlisted sizes (16:10
        // and 3440x1440), `apps/larp` starts `larp-ultrawide`'s any-resolution
        // patches for them, which put the size in the list and give the
        // camera, the UI and the render pools its aspect.
        target: Target::OutputSize { width_at: 0x654, height_at: 0x658 },
        choices: &[
            c("3840x2400", size(3840, 2400)),
            c("3840x2160", size(3840, 2160)),
            c("3440x1440", size(3440, 1440)),
            c("2560x1600", size(2560, 1600)),
            c("2560x1440", size(2560, 1440)),
            c("1920x1200", size(1920, 1200)),
            c("1920x1080", size(1920, 1080)),
            c("1680x1050", size(1680, 1050)),
            c("1664x936", size(1664, 936)),
            c("1280x800", size(1280, 800)),
            c("1280x720", size(1280, 720)),
        ],
        when: When::Start("the title makes its window and back buffers at this size once, at start"),
        env: Some("LARP_RESOLUTION"),
    },
    Setting {
        key: "display_mode",
        page: Page::Picture,
        label: "Window mode",
        about: "Borderless: fills the whole monitor with Direct Flip and instant Alt+Tab (default). Windowed: standard movable window with a frame. Alt+Enter toggles while playing.",
        target: Target::DisplayMode,
        choices: &[c("borderless", 1.0), c("windowed", 0.0)],
        when: When::Now,
        env: Some("LARP_DISPLAY_MODE"),
    },
    Setting {
        key: "hdr",
        page: Page::Picture,
        label: "HDR10",
        about: "HDR10 output (BT.2020 PQ). Requires Windows HDR turned on for your display; falls back cleanly to SDR otherwise.",
        target: Target::Hdr,
        choices: &[c("off", 0.0), c("on", 1.0)],
        when: When::Start("the title queries HDR capability once at startup"),
        env: Some("LARP_HDR"),
    },
    // The title's HDR fields, in its graphics part beside gamma: the
    // hdrPeakBrightness, hdrBlackLevels and hdrIntensity of its
    // settings.xml. Written into a live block they change nothing; the
    // title takes them at its settings manager's apply. Their effect was
    // measured on HDR10 captures (Game Bar, scRGB in nits) of one scene,
    // switching through F10 a few seconds apart, as below.
    Setting {
        key: "hdr_peak_brightness",
        page: Page::Picture,
        label: "HDR peak brightness",
        about: "Brightest highlights in HDR, in nits. Set it to your display's peak brightness. The game's default is 1000.",
        // graphics.hdrPeakBrightness (the title's default,
        // hdrPeakBrightnessGameDefaultNits, is 1000): the brightest pixel
        // went to about 450, 1050 and 1950 nits at 400, 1000 and 2000,
        // the 99th percentile to 240, 370 and 480, while the median
        // stayed near 50.
        target: field(0x484, Kind::U32),
        choices: HDR_PEAKS,
        when: When::Now,
        env: None,
    },
    Setting {
        key: "hdr_black_level",
        page: Page::Picture,
        label: "HDR black level",
        about: "How dark the shadows get in HDR. Lower gives deeper blacks. The game's default is 50.",
        // graphics.hdrBlackLevels: the darkest pixel went to about 0.21,
        // 0.34 and 1.1 nits at 0, 50 and 100, the 0.1th percentile to
        // 0.59, 0.75 and 1.37; the brighter pixels stayed.
        target: field(0x488, Kind::U32),
        choices: HDR_LEVELS,
        when: When::Now,
        env: None,
    },
    Setting {
        key: "hdr_brightness",
        page: Page::Picture,
        label: "HDR brightness",
        about: "Overall brightness of the picture in HDR. Highlights stay under the peak brightness. The game's default is 50.",
        // graphics.hdrIntensity: the median went to about 9, 55 and 91
        // nits at 0, 50 and 100; the brightest pixel stayed under the
        // peak brightness (about 1020 nits at 100 with a 1000 peak).
        target: field(0x474, Kind::U32),
        choices: HDR_LEVELS,
        when: When::Now,
        env: None,
    },
    Setting {
        key: "hdr_paper_white",
        page: Page::Picture,
        label: "HDR HUD brightness",
        about: "Brightness of the HUD, the game's menus and the F9 and F10 overlays in HDR, in nits. The default is 150.",
        target: Target::HdrPaperWhite,
        choices: HDR_PAPER_WHITES,
        when: When::Now,
        env: Some("LARP_HDR_PAPER_WHITE"),
    },
    Setting {
        key: "frame_rate",
        page: Page::Picture,
        label: "Frame-rate cap",
        about: "Frames a second the title aims for: the frame interval it asks for and the least step of its game clock.",
        // video.frameRateLimit: frame_settings_apply_display_q makes the
        // target interval and the game timer's least step from it at
        // every apply. Above 60 nothing else asks for a slower clock here:
        // the renderer's own limiter holds the rate (tequila-pc
        // render/frames.rs).
        target: field(0x660, Kind::U32),
        choices: &[
            c("20", 20.0),
            c("30", 30.0),
            c("40", 40.0),
            c("60", 60.0),
            c("80", 80.0),
            c("100", 100.0),
            c("120", 120.0),
            c("144", 144.0),
            c("240", 240.0),
        ],
        when: When::Now,
        env: Some("LARP_FRAME_RATE"),
    },
    Setting {
        key: "upscaler",
        page: Page::Picture,
        label: "Upscaler",
        about: "Game Default (TAAU) uses the game's upscaler. At 1920x1080 it renders at 1280x720. Select DLSS, FSR or XeSS to change the render scale.",
        target: Target::Upscaler,
        choices: &[c("off", 0.0), c("dlss", 1.0), c("fsr", 2.0), c("xess", 3.0)],
        when: When::Reset,
        env: Some("LARP_UPSCALER"),
    },
    Setting {
        key: "upscaler_mode",
        page: Page::Picture,
        label: "Upscaler mode",
        about: "Series S defaults to Quality (1280x720 at 1920x1080), Series X to Quality. Native DLAA on Series S is experimental up to 2560x1440.",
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
        env: Some("LARP_UPSCALER_SCALE"),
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
        env: Some("LARP_SHARPENING"),
    },
    Setting {
        key: "upscaler_sharpener",
        page: Page::Picture,
        label: "DLSS sharpener",
        about: "Sharpening filter used with DLSS: AMD RCAS (anti-ringing + denoise, default) or AMD CAS (contrast-adaptive micro-contrast). Switches live.",
        target: Target::Sharpener,
        choices: &[c("rcas", 0.0), c("cas", 1.0)],
        when: When::Now,
        env: Some("LARP_SHARPENER"),
    },
    Setting {
        key: "ray_reconstruction",
        page: Page::Picture,
        label: "Ray Reconstruction",
        about: "Use DLSS to denoise ray-traced reflections and shadows. Requires nvngx_dlssd.dll. The title's spatial filters are configured at startup.",
        target: Target::RayReconstruction,
        choices: &[c("off", 0.0), c("on", 1.0)],
        when: When::Now,
        env: Some("LARP_RR"),
    },
    Setting {
        key: "beer_rr",
        page: Page::Picture,
        label: "Max Ray Tracing",
        about: "Beer RR reflections: sharper on water, wet roads, glass and cars. Needs an RTX card, DLSS and Ray Reconstruction.",
        target: Target::BeerRr,
        choices: SWITCH,
        when: When::Start("the title's code is patched for it once, before it runs"),
        env: Some("LARP_RR_RAW_TITLE"),
    },
    Setting {
        key: "neural_rendering",
        page: Page::Picture,
        label: "Neural Rendering (DLSS 5)",
        about: "Off by default. Native Windows + upscaler. Get Runtimes in System. RTX 50 uses NVIDIA-signed NGX. RTX 20/30/40 uses hash-pinned openNR.",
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
        choices: &[c("100%", 1.0), c("75%", 0.75), c("50%", 0.5), c("25%", 0.25)],
        when: When::Now,
        env: None,
    },
    Setting {
        key: "frame_generation",
        page: Page::Picture,
        label: "Frame generation",
        about: "Pictures generated between the title's frames: one, two or three to each (2x to 4x; FSR is 2x; XeSS is 2x on NVIDIA/AMD and up to 4x on Intel Arc). Needs DLSS, FSR or XeSS upscaling.",
        target: Target::FrameGeneration,
        choices: &[c("off", 0.0), c("2x", 1.0), c("3x", 2.0), c("4x", 3.0)],
        when: When::Now,
        env: Some("LARP_FRAME_GENERATION"),
    },
    Setting {
        key: "frame_generator",
        page: Page::Picture,
        label: "Frame generator",
        about: "What generates the pictures between the title's frames: NVIDIA DLSS frame generation (nvngx_dlssg.dll; RTX 40/50 or MFG-Unlocker), AMD FSR (2x on any card), or Intel XeSS (2x on NVIDIA/AMD, 2x-4x on Intel Arc; libxess_fg.dll + libxell.dll in xess\\ beside the program).",
        target: Target::FrameGenerator,
        choices: &[c("dlss", 1.0), c("fsr", 2.0), c("xess", 3.0)],
        when: When::Now,
        env: Some("LARP_FRAME_GENERATOR"),
    },
    Setting {
        key: "reflex",
        page: Page::Picture,
        label: "NVIDIA Reflex",
        about: "The driver starts each frame's game tick as late as the card can take the frame, so what the pad does shows sooner. Boost also holds the card at its highest clock. NVIDIA cards.",
        target: Target::Reflex,
        choices: &[c("off", 0.0), c("on", 1.0), c("boost", 2.0)],
        when: When::Now,
        env: Some("LARP_REFLEX"),
    },
    Setting {
        key: "frame_warp",
        page: Page::Picture,
        label: "Reflex 2 Frame Warp",
        about: "Experimental. Warps the 3D view to your aim. Needs an upscaler. Uses Tequila's warp unless LARP_FRAME_WARP_BACKEND=ngx. Off with FSR or XeSS frame generation.",
        target: Target::FrameWarp,
        choices: &[c("off", 0.0), c("on", 1.0)],
        when: When::Now,
        env: None,
    },
    Setting {
        key: "frame_warp_reach",
        page: Page::Picture,
        label: "Frame Warp reach",
        about: "Degrees Frame Warp may turn a frame (less in 3rd person, vehicles, low FPS). Above 1.9 more edge smear, most of all with nvngx_latewarp.dll.",
        target: Target::FrameWarpReach,
        choices: &[c("1.0", 1.0), c("1.5", 1.5), c("1.9", 1.9), c("2.5", 2.5), c("3.0", 3.0), c("4.0", 4.0)],
        when: When::Now,
        env: Some("LARP_FRAME_WARP_MAX_DEG"),
    },
    Setting {
        key: "texture_detail",
        page: Page::Picture,
        label: "Texture detail",
        about: "Streamed textures one or two levels coarser than the title asks for, at every distance: each level down takes about three quarters off the nearest textures' memory on the card. For a card whose memory fills (the VRAM row of the panel, F9).",
        target: Target::TextureDetail,
        choices: &[c("full", 0.0), c("1 level down", 1.0), c("2 levels down", 2.0)],
        when: When::Now,
        env: Some("LARP_TEXTURE_DETAIL"),
    },
    Setting {
        key: "depth_of_field",
        page: Page::Picture,
        label: "Depth of field",
        about: "Off: no blur, everything stays in focus.",
        target: Target::ScreenEffect(ScreenEffect::DepthOfField),
        choices: SWITCH,
        when: When::Now,
        env: Some("LARP_DEPTH_OF_FIELD"),
    },
    Setting {
        key: "first_person",
        page: Page::Picture,
        label: "First-person view",
        about: "Switches to the character's view on foot and while driving. F7 also toggles it. Game build 1.0.2.1 only.",
        target: Target::FirstPerson,
        choices: SWITCH,
        when: When::Now,
        env: Some("LARP_FIRST_PERSON"),
    },
    Setting {
        key: "first_person_fov",
        page: Page::Picture,
        label: "First-person FOV",
        about: "Base horizontal field of view at 16:9. Zoom still works.",
        target: Target::FirstPersonFov,
        choices: numbers![
            70, 71, 72, 73, 74, 75, 76, 77, 78, 79,
            80, 81, 82, 83, 84, 85, 86, 87, 88, 89,
            90, 91, 92, 93, 94, 95, 96, 97, 98, 99,
            100, 101, 102, 103, 104, 105, 106, 107, 108, 109,
            110, 111, 112, 113, 114, 115, 116, 117, 118, 119, 120,
        ],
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
        env: Some("LARP_VIGNETTE"),
    },
    Setting {
        key: "aim_vignette",
        page: Page::Picture,
        label: "Aim and speed vignette",
        about: "Experimental, game build 1.0.2.1 only. Off: no dark vignette when aiming or moving fast; the exposure then stays as it is too.",
        target: Target::ScreenEffect(ScreenEffect::AimVignette),
        choices: SWITCH,
        when: When::Start("the title's code is patched for it once, before it runs"),
        env: Some("LARP_AIM_VIGNETTE"),
    },
    Setting {
        key: "dark_edges",
        page: Page::Picture,
        label: "Dark screen edges",
        about: "Off: the top, the bottom and the sides of the picture are not darkened.",
        target: Target::ScreenEffect(ScreenEffect::DarkEdges),
        choices: SWITCH,
        when: When::Now,
        env: Some("LARP_DARK_EDGES"),
    },
    Setting {
        key: "heat_haze",
        page: Page::Picture,
        label: "Heat haze",
        about: "Off: the air over hot ground does not shimmer.",
        target: Target::ScreenEffect(ScreenEffect::HeatHaze),
        choices: SWITCH,
        when: When::Now,
        env: Some("LARP_HEAT_HAZE"),
    },
    Setting {
        key: "draw_scale",
        page: Page::Picture,
        label: "Draw distance scale",
        about: "Scales object, grass and nearby texture detail distances. Default 100%. Higher values increase CPU and VRAM use.",
        target: Target::DrawScale,
        choices: DRAW_SCALE,
        when: When::Now,
        env: Some("LARP_DRAW_SCALE"),
    },
    Setting {
        key: "crowd_density",
        page: Page::Picture,
        label: "Crowd density",
        about: "Scales ambient pedestrian and scenario spawn density live (0% to 150%) to cut CPU AI and draw load (1.0.2.1).",
        target: Target::CrowdDensity,
        choices: DENSITY_SCALE,
        when: When::Now,
        env: Some("LARP_CROWD_DENSITY"),
    },
    Setting {
        key: "traffic_density",
        page: Page::Picture,
        label: "Traffic density",
        about: "Scales road and parked vehicle spawn density live (0% to 150%) to cut CPU simulation and draw load (1.0.2.1).",
        target: Target::TrafficDensity,
        choices: DENSITY_SCALE,
        when: When::Now,
        env: Some("LARP_TRAFFIC_DENSITY"),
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
        about: "0 turns TAA off. External temporal upscalers use 1 instead of 0 to preserve camera jitter.",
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
    Setting {
        key: "rain_fix",
        page: Page::Picture,
        label: "Rain Fix override (F10)",
        about: "Default follows the launcher. On or Off overrides it immediately. Missions and cutscenes keep their own rain.",
        target: Target::RainFix,
        choices: SWITCH,
        when: When::Now,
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
        env: Some("LARP_PANEL_SCALE"),
    },
    Setting {
        key: "panel_opacity",
        page: Page::Picture,
        label: "Performance overlay opacity",
        about: "How solid the F9 overlay's background is. Lower lets more of the game show through.",
        target: Target::PanelOpacity,
        choices: PANEL_OPACITIES,
        when: When::Now,
        env: Some("LARP_PANEL_OPACITY"),
    },
    Setting {
        key: "perf_alerts",
        page: Page::Picture,
        label: "Perf Alerts",
        about: "Auto warns only when VRAM, memory or shader compiling hurts FPS (F11 hides it). Always shows what limits FPS at the top. Off: none.",
        target: Target::PerfAlerts,
        choices: PERF_ALERTS,
        when: When::Now,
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
    untested("reflection_quality", "Reflection quality", "Quality of reflections.", 0x4c4, Kind::I32, QUALITY, When::Start("a crash was reported after changing reflections during play")),
    untested("subsurface_scatter_quality", "Subsurface scattering", "Quality of subsurface scattering (skin and the like).", 0x4c8, Kind::I32, QUALITY, When::Reset),
    untested("tessellation", "Tessellation", "Tessellation level.", 0x4d0, Kind::I32, QUALITY, When::Now),
    untested("texture_quality", "Texture quality", "Texture quality; no reader of it was found.", 0x4d4, Kind::I32, QUALITY, When::Now),
    untested("volumetrics_quality", "Volumetrics quality", "Quality of volumetric effects (fog, light shafts).", 0x4d8, Kind::I32, QUALITY, When::Now),
    untested("water_quality", "Water quality", "Quality of water.", 0x4dc, Kind::I32, QUALITY, When::Now),
    untested("async_compute_enabled", "Asynchronous compute", "Lets the title run work on its asynchronous compute queue.", 0x4f0, Kind::Bool, SWITCH, When::Now),
    untested("alpha_transmission", "Light through thin surfaces", "Quality of light through thin surfaces (leaves, cloth).", 0x4f4, Kind::I32, QUALITY, When::Now),
    untested("bvh_quality", "Ray-tracing structure quality", "Quality of the ray-tracing structures.", 0x4f8, Kind::I32, QUALITY, When::Now),
    untested("damage_models_enabled", "Damage models", "Damage models of vehicles and objects.", 0x4fc, Kind::Bool, SWITCH, When::Now),
    untested("decal_quality", "Decal quality", "Quality of decals.", 0x500, Kind::I32, QUALITY, When::Now),
    untested("decoration_resolution_shift", "Decoration texture shift", "Resolution of decoration textures, as a power-of-two shift down.", 0x504, Kind::I32, &[c("0", 0.0), c("1", 1.0), c("2", 2.0), c("3", 3.0)], When::Reset),
    untested("deepsurface_quality", "Deep surface quality", "Quality of deep surfaces (snow, mud, sand that deforms).", 0x508, Kind::I32, QUALITY, When::Reset),
    untested("directional_screen_space_shadow_quality", "Sun screen-space shadows", "Quality of the sun's screen-space shadows.", 0x50c, Kind::F32, &[c("0", 0.0), c("1", 1.0), c("2", 2.0), c("3", 3.0)], When::Now),
    untested("fur_display_quality", "Fur display quality", "Quality of fur.", 0x514, Kind::I32, QUALITY, When::Now),
    untested("grass_lod", "Grass detail distance", "Distance scale of grass detail.", 0x518, Kind::F32, &[c("0.25", 0.25), c("0.5", 0.5), c("0.75", 0.75), c("1", 1.0), c("1.5", 1.5), c("2", 2.0), c("4", 4.0)], When::Now),
    untested("hair_gpu_memory_budget", "Hair memory budget", "Memory budget of hair on the card.", 0x51c, Kind::I32, QUALITY, When::Now),
    untested("hair_simulation_quality", "Hair simulation quality", "Quality of the hair simulation.", 0x520, Kind::I32, QUALITY, When::Now),
    untested("lod_scale", "Object detail distance", "Distance scale of object detail.", 0x524, Kind::F32, &[c("0.25", 0.25), c("0.5", 0.5), c("0.75", 0.75), c("1", 1.0), c("1.5", 1.5), c("2", 2.0), c("4", 4.0)], When::Now),
    untested("tex_lod_scale_global", "Texture distance, all", "Texture detail distance scale, all textures.", 0x528, Kind::F32, &[c("0.25", 0.25), c("0.5", 0.5), c("0.75", 0.75), c("1", 1.0), c("1.5", 1.5), c("2", 2.0), c("4", 4.0)], When::Now),
    untested("tex_lod_scale_mat_high", "Texture distance, high mat.", "Texture detail distance scale, high-detail materials.", 0x52c, Kind::F32, &[c("0.0625", 0.0625), c("0.125", 0.125), c("0.1875", 0.1875), c("0.25", 0.25), c("0.375", 0.375), c("0.5", 0.5), c("1", 1.0)], When::Now),
    untested("tex_lod_scale_mat_med", "Texture distance, medium mat.", "Texture detail distance scale, medium-detail materials.", 0x530, Kind::F32, &[c("0.125", 0.125), c("0.25", 0.25), c("0.375", 0.375), c("0.5", 0.5), c("0.75", 0.75), c("1", 1.0), c("2", 2.0)], When::Now),
    untested("tex_lod_scale_mat_low", "Texture distance, low mat.", "Texture detail distance scale, low-detail materials.", 0x534, Kind::F32, &[c("0.25", 0.25), c("0.5", 0.5), c("0.75", 0.75), c("1", 1.0), c("1.5", 1.5), c("2", 2.0), c("4", 4.0)], When::Now),
    untested("tex_lod_scale_buildings", "Texture distance, buildings", "Texture detail distance scale, buildings.", 0x538, Kind::F32, &[c("0.25", 0.25), c("0.5", 0.5), c("0.75", 0.75), c("1", 1.0), c("1.5", 1.5), c("2", 2.0), c("4", 4.0)], When::Now),
    untested("tex_lod_scale_objects", "Texture distance, objects", "Texture detail distance scale, objects.", 0x53c, Kind::F32, &[c("0.25", 0.25), c("0.5", 0.5), c("0.75", 0.75), c("1", 1.0), c("1.5", 1.5), c("2", 2.0), c("4", 4.0)], When::Now),
    untested("tex_lod_scale_hd", "Texture distance, HD models", "Texture detail distance scale, high-detail models.", 0x540, Kind::F32, &[c("0.25", 0.25), c("0.5", 0.5), c("0.75", 0.75), c("1", 1.0), c("1.5", 1.5), c("2", 2.0), c("4", 4.0)], When::Now),
    untested("tex_lod_scale_orphan_hd", "Texture distance, lone HD", "Texture detail distance scale, high-detail models without a parent.", 0x544, Kind::F32, &[c("0.25", 0.25), c("0.5", 0.5), c("0.75", 0.75), c("1", 1.0), c("1.5", 1.5), c("2", 2.0), c("4", 4.0)], When::Now),
    untested("tex_lod_scale_lod", "Texture distance, distant", "Texture detail distance scale, distant models.", 0x548, Kind::F32, &[c("0.5", 0.5), c("1", 1.0), c("1.5", 1.5), c("2", 2.0), c("3", 3.0), c("4", 4.0), c("8", 8.0)], When::Now),
    untested("tex_lod_scale_slod1", "Texture distance, far 1", "Texture detail distance scale, far models, level 1.", 0x54c, Kind::F32, &[c("1", 1.0), c("2", 2.0), c("3", 3.0), c("4", 4.0), c("6", 6.0), c("8", 8.0), c("16", 16.0)], When::Now),
    untested("tex_lod_scale_slod2", "Texture distance, far 2", "Texture detail distance scale, far models, level 2.", 0x550, Kind::F32, &[c("2", 2.0), c("4", 4.0), c("6", 6.0), c("8", 8.0), c("12", 12.0), c("16", 16.0), c("32", 32.0)], When::Now),
    untested("tex_lod_scale_slod3", "Texture distance, far 3", "Texture detail distance scale, far models, level 3.", 0x554, Kind::F32, &[c("4", 4.0), c("8", 8.0), c("12", 12.0), c("16", 16.0), c("24", 24.0), c("32", 32.0), c("64", 64.0)], When::Now),
    untested("tex_lod_scale_slod4", "Texture distance, far 4", "Texture detail distance scale, far models, level 4.", 0x558, Kind::F32, &[c("8", 8.0), c("16", 16.0), c("24", 24.0), c("32", 32.0), c("48", 48.0), c("64", 64.0), c("128", 128.0)], When::Now),
    untested("small_cull_threshold", "Small object cull size", "Size under which small objects are not drawn.", 0x55c, Kind::F32, &[c("0", 0.0), c("0.5", 0.5), c("1", 1.0), c("2", 2.0), c("4", 4.0)], When::Now),
    untested("max_tex_upgrades_per_frame", "Texture upgrades a frame", "Texture detail upgrades the streamer makes a frame at most.", 0x560, Kind::I32, &[c("1", 1.0), c("2", 2.0), c("5", 5.0), c("10", 10.0), c("20", 20.0), c("40", 40.0)], When::Now),
    untested("texture_streaming_quality", "Texture streaming quality", "Quality of texture streaming.", 0x564, Kind::I32, QUALITY, When::Now),
    untested("lens_flares_screen_res_div_exponent", "Lens flare resolution shift", "Resolution of lens flares, as a power-of-two division of the screen.", 0x568, Kind::I32, &[c("0", 0.0), c("1", 1.0), c("2", 2.0), c("3", 3.0), c("4", 4.0)], When::Now),
    untested("ped_max_texture_quality", "People texture limit", "Highest texture quality of people.", 0x57c, Kind::I32, QUALITY, When::Now),
    untested("ped_prop_max_texture_quality", "People props texture limit", "Highest texture quality of people's props.", 0x580, Kind::I32, QUALITY, When::Now),
    untested("pom_quality", "Parallax occlusion quality", "Quality of parallax occlusion mapping.", 0x584, Kind::I32, QUALITY, When::Now),
    untested("rt_directional_shadows", "Ray-traced sun shadows", "Ray-traced shadows of the sun.", 0x588, Kind::I32, QUALITY, When::Now),
    // The scene these are traced in (0x84CEA58) is made once, at the start, with 33 instance lists above Low and
    // one at Low. The title reads the field again at any frame reset (0x5B28110): turned up, the passes read past
    // the one list (0x4EAB820); turned down, the bit lists shrink to Low's size (0x5B28160) under a scene that still
    // has more (0x3283045), and the heap breaks. From VODKA v0.9.0 (f00685be4), GPL-3.0-or-later.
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
    // Restart-only after larp-more-better (GPL-3.0-or-later): a live toggle
    // corrupts tree geometry. The default (the title's) is left alone.
    untested(
        "tree_tessellation_enabled",
        "Tree tessellation",
        "Tessellation of trees. Off can reduce tree flicker and GPU load; needs a restart.",
        0x5cc,
        Kind::Bool,
        SWITCH,
        When::Start("tessellation changes require a restart to avoid geometry corruption"),
    ),
    untested("imposter_quality", "Imposter quality", "Quality of imposters (flat stand-ins for distant objects).", 0x5d0, Kind::I32, QUALITY, When::Now),
    untested("vehicle_lod_bias", "Vehicle detail bias", "Detail bias of vehicles.", 0x5d4, Kind::F32, &[c("-1", -1.0), c("-0.5", -0.5), c("0", 0.0), c("0.5", 0.5), c("1", 1.0)], When::Now),
    untested("vehicle_max_texture_quality", "Vehicle texture limit", "Highest texture quality of vehicles.", 0x5d8, Kind::I32, QUALITY, When::Now),
    untested("vehicle_hd_count", "High-detail vehicles", "Vehicles in high detail at once.", 0x5dc, Kind::I32, &[c("0", 0.0), c("1", 1.0), c("2", 2.0), c("3", 3.0), c("4", 4.0), c("6", 6.0), c("8", 8.0)], When::Now),
    untested("volumetrics_lighting_quality", "Volumetric lighting quality", "Quality of the lighting of volumetric effects.", 0x5e0, Kind::I32, QUALITY, When::Reset),
    untested("volumetrics_raymarch_resolution_unclamped", "Volumetric full resolution", "Ray marching of volumetric effects at an unclamped resolution.", 0x5e8, Kind::Bool, SWITCH, When::Reset),
    untested("water_lighting_quality", "Water lighting quality", "Quality of the lighting of water.", 0x5ec, Kind::I32, QUALITY, When::Reset),
    untested("water_reflection_res_x", "Water reflection width", "Width of the water reflection.", 0x5f0, Kind::I32, &[c("256", 256.0), c("512", 512.0), c("1024", 1024.0), c("2048", 2048.0)], When::Now),
    untested("water_reflection_res_y", "Water reflection height", "Height of the water reflection.", 0x5f4, Kind::I32, &[c("128", 128.0), c("256", 256.0), c("512", 512.0), c("1024", 1024.0)], When::Now),
    untested("water_reflection_ssr", "Water screen-space reflection", "Screen-space reflections on water.", 0x5f8, Kind::Bool, SWITCH, When::Now),
    untested("water_simulation_quality", "Water simulation quality", "Quality of the water simulation.", 0x604, Kind::I32, QUALITY, When::Reset),
    untested("water_surface_wave_sim_quality", "Water wave simulation", "Quality of the water surface wave simulation.", 0x608, Kind::I32, QUALITY, When::Now),
    untested("water_tessellation_quality", "Water tessellation", "Tessellation of water.", 0x60c, Kind::I32, QUALITY, When::Now),
    untested("weapon_max_texture_quality", "Weapon texture limit", "Highest texture quality of weapons.", 0x610, Kind::I32, QUALITY, When::Now),
    untested("world_height_shadow_quality", "Height-map shadow quality", "Quality of the world height-map shadows.", 0x614, Kind::F32, &[c("0", 0.0), c("1", 1.0), c("2", 2.0), c("3", 3.0)], When::Now),
    untested("map_msaa", "Map multisampling", "Multisampling of the map.", 0x618, Kind::Bool, SWITCH, When::Now),
    untested("vrs_enabled", "Variable-rate shading", "Variable-rate shading.", 0x619, Kind::Bool, SWITCH, When::Now),
    untested("timecycle_quality", "Time-of-day quality", "Quality of the time-of-day effects.", 0x61c, Kind::I32, QUALITY, When::Now),
    untested("manual_mip_bias", "Texture level bias", "Texture level bias added by hand (below 0 sharper, above 0 blurrier).", 0x620, Kind::F32, &[c("-2", -2.0), c("-1", -1.0), c("-0.5", -0.5), c("0", 0.0), c("0.5", 0.5), c("1", 1.0)], When::Now),
    // Rows of this program alone: Tequila's settings have none of these.
    Setting {
        key: "rr_preset",
        page: Page::Picture,
        label: "Ray Reconstruction preset",
        about: "The model Ray Reconstruction works with, until the game closes. Auto: E, and F for Performance and Ultra Performance where the driver has it.",
        target: Target::RrPreset,
        choices: &[c("auto", 0.0), c("d", 4.0), c("e", 5.0), c("f", 6.0)],
        when: When::Now,
        env: Some("LARP_DLSS_RR_PRESET"),
    },
    Setting {
        key: "dlss_preset",
        page: Page::Picture,
        label: "DLSS model",
        about: "The model DLSS works with. Default: M, and K at native size, where M costs more of the card's time.",
        target: Target::DlssPreset,
        choices: &[c("k", 11.0), c("j", 10.0), c("m", 13.0), c("l", 12.0)],
        when: When::Now,
        env: Some("LARP_DLSS_PRESET"),
    },
    Setting {
        key: "fsr4_int8",
        page: Page::Picture,
        label: "FSR 4 INT8 model",
        about: "FSR with your own amd_fidelityfx_upscaler_dx12.dll from the folder fsr4-int8 beside settings.ini in the place of AMD's.",
        target: Target::Fsr4Int8,
        choices: SWITCH,
        when: When::Start("AMD's library is loaded once, before the game begins"),
        env: Some("LARP_FSR4_INT8"),
    },
    Setting {
        key: "hud_placement",
        page: Page::Picture,
        label: "HUD placement",
        about: "Experimental: where the radar is on a picture wider than 16:9, beside the rest of the interface or at the screen's edge.",
        target: Target::HudPlacement,
        choices: &[c("centered", 0.0), c("screen edges", 1.0)],
        when: When::Now,
        env: Some("LARP_HUD_PLACEMENT"),
    },
    Setting {
        key: "hud_scale",
        page: Page::Picture,
        label: "HUD scale",
        about: "Experimental: the size of the radar, which stays in the lower left corner. Not at 3840x2160 with LARP_UI_PLANE_4K=0, where the engine draws the interface into the picture itself.",
        target: Target::HudScale,
        choices: &[c("50%", 0.5), c("75%", 0.75), c("100%", 1.0), c("125%", 1.25), c("150%", 1.5)],
        when: When::Now,
        env: Some("LARP_HUD_SCALE"),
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
        env: Some("LARP_EXPOSURE"),
    },
    Setting {
        key: "nvapi_cvv",
        page: Page::Picture,
        label: "NVAPI CPU-Visible VRAM (CVV)",
        about: "For an NVIDIA card with Resizable BAR where Windows has no memory of the card the processor writes (RTX 20, or Windows before 11 24H2): NVIDIA's driver gives it. Changes nothing where Windows has it.",
        target: Target::NvapiCvv,
        choices: &[c("off", 0.0), c("on", 1.0)],
        when: When::Start("the card's memory is taken once, at the start"),
        env: Some("LARP_CVV"),
    },
    Setting {
        key: "ray_tracing",
        page: Page::Picture,
        label: "Ray tracing",
        about: "Off: nothing is built for rays and they find nothing, which is faster; rooms are darker. Software is the same as hardware here.",
        target: Target::Light(Light::Rays),
        choices: &[c("hardware", 1.0), c("software", 2.0), c("off", 0.0)],
        when: When::Start("the title takes memory for what rays find when it loads it"),
        env: Some("LARP_RAY_TRACING"),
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
        env: Some("LARP_DISTANT_RT_SHADOWS"),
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
        env: Some("LARP_SHADOW_LIFT"),
    },
    Setting {
        key: "water_light",
        page: Page::Picture,
        label: "Water light",
        about: "Off: no light in the depth of water, which is darker and bluer then, and a little faster.",
        target: Target::Light(Light::Water),
        choices: SWITCH,
        when: When::Now,
        env: Some("LARP_WATER_LIGHT"),
    },
    Setting {
        key: "leave_out",
        page: Page::Picture,
        label: "Heap defrag and heat haze",
        about: "Left out: neither the heap's defragmentation nor the shimmering air run. For tests.",
        target: Target::Light(Light::Passes),
        choices: &[c("run", 1.0), c("left out", 0.0)],
        when: When::Now,
        env: Some("LARP_LEAVE_OUT"),
    },
    Setting {
        key: "light_estimate",
        page: Page::Picture,
        label: "Light estimate",
        about: "Puts an estimate where rays would find the light of walls and floors. More is brighter in the shade; off, rooms are dark. Only with ray tracing off.",
        target: Target::Light(Light::Estimate),
        choices: &[c("0.8", 0.8), c("1", 1.0), c("0.5", 0.5), c("off", 0.0)],
        when: When::Now,
        env: Some("LARP_AMBIENT"),
    },
    Setting {
        key: "neutral_probe",
        page: Page::Picture,
        label: "Neutral probe light",
        about: "The same faint grey light everywhere in place of the light estimate. Only with ray tracing off.",
        target: Target::Light(Light::Neutral),
        choices: &[c("off", 0.0), c("on", 0.3)],
        when: When::Now,
        env: Some("LARP_PROBE_NEUTRAL"),
    },
    Setting {
        key: "reflection_estimate",
        page: Page::Picture,
        label: "Reflection estimate",
        about: "Reflections show an estimate of what is around. Its colours are rough. Only with ray tracing off.",
        target: Target::Light(Light::Reflections),
        choices: &[c("off", 0.0), c("on", 1.0)],
        when: When::Now,
        env: Some("LARP_AMBIENT_SPECULAR"),
    },
    Setting {
        key: "fog_cap",
        page: Page::Picture,
        label: "Fog brightness cap",
        about: "The most fog and haze are lit, as a multiple of the light around. Less is less glow. Needs the light estimate. Only with ray tracing off.",
        target: Target::Light(Light::Air),
        choices: &[c("1", 1.0), c("0.5", 0.5), c("0.6", 0.6), c("0.75", 0.75), c("1.5", 1.5), c("2", 2.0), c("no cap", 0.0)],
        when: When::Now,
        env: Some("LARP_AMBIENT_AIR"),
    },
    Setting {
        key: "mirror_light",
        page: Page::Picture,
        label: "Mirror light",
        about: "Lights the room in mirrors, which is black otherwise. More is brighter. Needs the light estimate. Only with ray tracing off.",
        target: Target::Light(Light::Mirror),
        choices: &[c("1", 1.0), c("off", 0.0), c("2", 2.0), c("4", 4.0)],
        when: When::Now,
        env: Some("LARP_MIRROR_AMBIENT"),
    },
    Setting {
        key: "mip_bias",
        page: Page::Picture,
        label: "Texture LOD bias",
        about: "Below 0 surfaces are sharper and may flicker. Stable follows the upscaler's render size where the title has not asked for sharper ones itself; auto goes one level further than the render size, auto-soft does not.",
        target: Target::MipBias,
        choices: MIP_BIASES,
        when: When::Start("the title makes its samplers when it starts"),
        env: Some("LARP_MIP_BIAS"),
    },
    Setting {
        key: "darkening_strength",
        page: Page::Picture,
        label: "Screen darkening strength",
        about: "How much of the dark screen edges and of the overlay there is. Custom: as their own options say.",
        target: Target::Darkening,
        choices: &[c("custom", -1.0), c("0%", 0.0), c("25%", 0.25), c("50%", 0.5), c("75%", 0.75), c("100%", 1.0)],
        when: When::Now,
        env: Some("LARP_DARKENING_STRENGTH"),
    },
    Setting {
        key: "screen_overlay",
        page: Page::Picture,
        label: "Screen overlay",
        about: "Off: no texture is laid over the whole picture.",
        target: Target::ScreenEffect(ScreenEffect::Overlay),
        choices: SWITCH,
        when: When::Now,
        env: Some("LARP_SCREEN_OVERLAY"),
    },
    Setting {
        key: "lens_flare",
        page: Page::Picture,
        label: "Lens flare",
        about: "Off: the sun and lamps make no flares in the lens.",
        target: Target::ScreenEffect(ScreenEffect::LensFlare),
        choices: SWITCH,
        when: When::Now,
        env: Some("LARP_LENS_FLARE"),
    },
    Setting {
        key: "weather",
        page: Page::Picture,
        label: "Weather",
        about: "Rain: wet weathers bring rain that falls. Varied: every weather in turn too, seasons and story not followed.",
        target: Target::WeatherLook,
        choices: &[c("game", 0.0), c("rain", 1.0), c("varied", 2.0)],
        when: When::Start("the title's code is patched for it once, before it runs"),
        env: Some("LARP_WEATHER"),
    },
    Setting {
        key: "panel_side",
        page: Page::Picture,
        label: "F9 panel side",
        about: "Put the F9 performance overlay in the top left (the default) or the top right corner of the screen.",
        target: Target::PanelSide,
        choices: PANEL_SIDES,
        when: When::Now,
        env: Some("LARP_HUD_SIDE"),
    },
    // (Tequila has these two in its menu only, for as long as the game runs.)
    ours(
        "hdr_brightness_multiplier",
        "HDR Brightness Multiplier",
        "Scale HDR scene exposure from 0.25x to 4x. HUD brightness stays the same.",
        Ours::HdrBrightness,
        &[
            c("0.25x", 0.25),
            c("0.50x", 0.5),
            c("0.75x", 0.75),
            c("0.875x", 0.875),
            c("1.00x", 1.0),
            c("1.125x", 1.125),
            c("1.25x", 1.25),
            c("1.50x", 1.5),
            c("1.75x", 1.75),
            c("2.00x", 2.0),
            c("2.50x", 2.5),
            c("3.00x", 3.0),
            c("3.50x", 3.5),
            c("4.00x", 4.0),
        ],
        When::Now,
        Some("LARP_HDR_BRIGHTNESS"),
    ),
    ours(
        "hdr_peak_nits",
        "HDR Peak Nits",
        "The brightest the game makes its HDR picture for. Display follows the peak the screen reports.",
        Ours::HdrPeak,
        &[
            c("Display", 0.0),
            c("400", 400.0),
            c("500", 500.0),
            c("600", 600.0),
            c("700", 700.0),
            c("800", 800.0),
            c("900", 900.0),
            c("1000", 1000.0),
            c("1200", 1200.0),
            c("1400", 1400.0),
            c("1500", 1500.0),
            c("1600", 1600.0),
            c("2000", 2000.0),
            c("3000", 3000.0),
            c("4000", 4000.0),
            c("10000", 10000.0),
        ],
        When::Start("the title is told of the screen once"),
        Some("LARP_HDR_PEAK_NITS"),
    ),
    ours(
        "adapter",
        "Graphics card",
        "Which card draws the game, by its place in the PC's list of cards; another takes over if it cannot.",
        Ours::Adapter,
        &[c("#1", 1.0), c("#2", 2.0), c("#3", 3.0), c("#4", 4.0)],
        When::Start("everything is made with the card"),
        Some("LARP_ADAPTER"),
    ),
    ours(
        "pace",
        "Frame pacing",
        "Each frame stays for the same number of screen refreshes. Auto: for as few as the PC keeps up with.",
        Ours::Pace,
        &[c("off", 0.0), c("auto", -1.0), c("1", 1.0), c("2", 2.0), c("4", 4.0)],
        When::Now,
        Some("LARP_PACE"),
    ),
    ours(
        "skip_intro",
        "Skip intro videos",
        "On leaves out the videos before the menu; all leaves out the menu's moving pictures as well.",
        Ours::SkipIntro,
        &[c("off", 0.0), c("on", 1.0), c("all", 2.0)],
        When::Now,
        Some("LARP_SKIP_INTRO"),
    ),
    ours(
        "skip_start",
        "Skip start screen",
        "Presses A for you every two seconds until the world is there.",
        Ours::SkipStart,
        SWITCH,
        When::Now,
        Some("LARP_SKIP_START"),
    ),
    ours(
        "dark_title",
        "Dark title bar",
        "The window's title bar; auto is as Windows has its apps.",
        Ours::DarkTitle,
        &[c("off", 0.0), c("on", 1.0), c("auto", 2.0)],
        When::Now,
        Some("LARP_DARK_TITLE"),
    ),
    ours("keep_awake", "Keep screen on", "The screen stays on while the game runs.", Ours::KeepAwake, SWITCH, When::Now, Some("LARP_KEEP_AWAKE")),
    ours(
        "pause_idle",
        "Idle power saver",
        "Paused and not touched for this long, the game goes at 5 frames a second until you touch something.",
        Ours::PauseIdle,
        &[c("off", 0.0), c("1 min", 60.0), c("5 min", 300.0)],
        When::Now,
        Some("LARP_PAUSE_IDLE_SECS"),
    ),
    ours(
        "record_side",
        "Render thread priority boost",
        "The threads that draw go before the game's other workers. Off: as the game ranks them.",
        Ours::RecordSide,
        SWITCH,
        When::Start("the title makes its threads at start"),
        Some("LARP_RECORD_SIDE"),
    ),
    ours(
        "screenshot_folder",
        "Screenshot folder",
        "Where pictures of the screen go: beside your saves, in Pictures, or in Videos/Captures.",
        Ours::ScreenshotFolder,
        &[c("tequila", 0.0), c("pictures", 1.0), c("captures", 2.0)],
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
        Some("LARP_DSP_GAIN"),
    ),
    ours(
        "aspect_ratio",
        "Aspect ratio",
        "The shape of the picture at a Resolution of 2560x1440, with as many lines: 21:9 is 3440x1440.",
        Ours::AspectRatio,
        &[c("16:9", 0.0), c("16:10", 1.0), c("21:9", 2.0), c("32:9", 3.0), c("4:3", 4.0)],
        When::Start("the title makes its window and back buffers at this size once, at start"),
        Some("LARP_ASPECT"),
    ),
    ours(
        "supersampling",
        "Supersampling",
        "Draws a larger picture than the Resolution and brings it down to it. Only up to 3840x2160 (2560x1440 on Series S): 1.5 at 2560x1440, 2 at 1920x1080.",
        Ours::Supersampling,
        &[c("off", 0.0), c("1.25", 1.25), c("1.5", 1.5), c("2", 2.0)],
        When::Start("the title makes its window and back buffers at this size once, at start"),
        Some("LARP_SUPERSAMPLING"),
    ),
    ours(
        "stretch",
        "Stretch",
        "Fills a window of another shape with the picture, in place of black beside it.",
        Ours::Stretch,
        SWITCH,
        When::Now,
        Some("LARP_STRETCH"),
    ),
    ours(
        "pause_bars",
        "Black bars beside the pause menu",
        "On a picture wider than 16:9: black beside the pause menu and the map, in place of the world.",
        Ours::PauseBars,
        SWITCH,
        When::Now,
        Some("LARP_PAUSE_BARS"),
    ),
    ours(
        "cutscene_bars",
        "Black bars in cutscenes",
        "The game's black bars above and below its cutscenes.",
        Ours::CutsceneBars,
        SWITCH,
        When::Now,
        Some("LARP_CUTSCENE_BARS"),
    ),
    ours(
        "preload_workers",
        "Precompile workers",
        "How many threads compile shaders before the game starts. Auto: all of the processor's but two.",
        Ours::PreloadWorkers,
        &[c("auto", 0.0), c("1", 1.0), c("2", 2.0), c("4", 4.0), c("6", 6.0), c("8", 8.0), c("12", 12.0), c("16", 16.0), c("24", 24.0), c("32", 32.0)],
        When::Start("shaders are compiled before the title starts"),
        Some("LARP_PRELOAD_JOBS"),
    ),
    // ---- Wave D3.6: Advanced Options — Newly Decoded RAGE 0x6F8 CSettings Fields ----
    Setting {
        key: "ambient_lighting_quality",
        page: Page::Picture,
        label: "Ambient lighting",
        about: "Secondary ambient occlusion and skylight fill shading quality (rage__fwGraphicsSettings+0x494).",
        target: Target::Field { at: 0x494, kind: Kind::I32 },
        choices: QUALITY,
        when: When::Reset,
        env: Some("LARP_AMBIENT_LIGHTING"),
    },
    Setting {
        key: "hair_quality",
        page: Page::Picture,
        label: "Hair quality",
        about: "Character hair strand density and shading fidelity (rage__fwGraphicsSettings+0x4B0).",
        target: Target::Field { at: 0x4B0, kind: Kind::I32 },
        choices: QUALITY,
        when: When::Start("hair strand buffers are sized when the renderer starts"),
        env: Some("LARP_HAIR_QUALITY"),
    },
    Setting {
        key: "particle_lighting_quality",
        page: Page::Picture,
        label: "Particle lighting",
        about: "Light scattering and illumination on smoke, spray, and sparks (fwAdvancedGraphics+0x578).",
        target: Target::Field { at: 0x578, kind: Kind::I32 },
        choices: QUALITY,
        when: When::Reset,
        env: Some("LARP_PARTICLE_LIGHTING"),
    },
    Setting {
        key: "scattering_volume_quality",
        page: Page::Picture,
        label: "Volumetric fog scattering",
        about: "Volumetric fog scattering and atmospheric light shaft quality (fwAdvancedGraphics+0x598).",
        target: Target::Field { at: 0x598, kind: Kind::I32 },
        choices: QUALITY,
        when: When::Reset,
        env: Some("LARP_SCATTERING_VOLUME"),
    },
    Setting {
        key: "volumetrics_raymarch_quality",
        page: Page::Picture,
        label: "Volumetric fog froxels",
        about: "Froxel raymarch quality tier for volumetric fog and haze (fwAdvancedGraphics+0x5E4).",
        target: Target::Field { at: 0x5E4, kind: Kind::I32 },
        choices: QUALITY,
        when: When::Reset,
        env: Some("LARP_VOLUMETRICS_RAYMARCH"),
    },
    Setting {
        key: "terrain_quality",
        page: Page::Picture,
        label: "Terrain texture quality",
        about: "Ground material layering, blending detail, and terrain surface resolution (fwAdvancedGraphics+0x5BC).",
        target: Target::Field { at: 0x5BC, kind: Kind::I32 },
        choices: QUALITY,
        when: When::Reset,
        env: Some("LARP_TERRAIN_QUALITY"),
    },
    Setting {
        key: "terrain_shadow_quality",
        page: Page::Picture,
        label: "Terrain shadow quality",
        about: "Self-shadowing precision across ground and terrain geometry (fwAdvancedGraphics+0x5C0).",
        target: Target::Field { at: 0x5C0, kind: Kind::I32 },
        choices: QUALITY,
        when: When::Reset,
        env: Some("LARP_TERRAIN_SHADOW_QUALITY"),
    },
    Setting {
        key: "water_reflection_quality",
        page: Page::Picture,
        label: "Water reflection quality",
        about: "Reflection pass quality tier across ocean, canals, and pools (fwAdvancedGraphics+0x5FC).",
        target: Target::Field { at: 0x5FC, kind: Kind::I32 },
        choices: QUALITY,
        when: When::Reset,
        env: Some("LARP_WATER_REFLECTION_QUALITY"),
    },
    Setting {
        key: "water_refraction_quality",
        page: Page::Picture,
        label: "Water refraction quality",
        about: "Underwater refraction and optical distortion quality (fwAdvancedGraphics+0x600).",
        target: Target::Field { at: 0x600, kind: Kind::I32 },
        choices: QUALITY,
        when: When::Reset,
        env: Some("LARP_WATER_REFRACTION_QUALITY"),
    },
    Setting {
        key: "sharpen_enabled",
        page: Page::Picture,
        label: "Engine sharpen pass",
        about: "Enables RAGE's native post-process sharpening toggle (fwAdvancedGraphics+0x5B0).",
        target: Target::Field { at: 0x5B0, kind: Kind::Bool },
        choices: SWITCH,
        when: When::Now,
        env: Some("LARP_SHARPEN_ENABLED"),
    },
    Setting {
        key: "rage_anisotropic_filtering",
        page: Page::Picture,
        label: "Engine anisotropic field",
        about: "Native RAGE anisotropicFiltering field in fwGraphicsSettings (+0x498).",
        target: Target::Field { at: 0x498, kind: Kind::U32 },
        choices: &[c("off", 0.0), c("2x", 2.0), c("4x", 4.0), c("8x", 8.0), c("16x", 16.0)],
        when: When::Reset,
        env: Some("LARP_RAGE_ANISO"),
    },
    Setting {
        key: "hdr_filmic_mode",
        page: Page::Picture,
        label: "HDR filmic tone mode",
        about: "Enables RAGE's filmic HDR tone-mapping mode (fwGraphicsSettings+0x48C).",
        target: Target::Field { at: 0x48C, kind: Kind::Bool },
        choices: SWITCH,
        when: When::Reset,
        env: Some("LARP_HDR_FILMIC_MODE"),
    },
    Setting {
        key: "pop_ped_density_tier",
        page: Page::Picture,
        label: "Population ped tier",
        about: "Native RAGE pedestrian crowd density tier in fwPopulationSettings (+0x6D0).",
        target: Target::Field { at: 0x6D0, kind: Kind::I32 },
        choices: QUALITY,
        when: When::Now,
        env: Some("LARP_POP_PED_TIER"),
    },
    Setting {
        key: "pop_vehicle_density_tier",
        page: Page::Picture,
        label: "Population traffic tier",
        about: "Native RAGE vehicle traffic density tier in fwPopulationSettings (+0x6D4).",
        target: Target::Field { at: 0x6D4, kind: Kind::I32 },
        choices: QUALITY,
        when: When::Now,
        env: Some("LARP_POP_VEHICLE_TIER"),
    },
    Setting {
        key: "physics_quality",
        page: Page::Picture,
        label: "Physics simulation quality",
        about: "Native RAGE physics solver quality tier in fwPhysicsSettings (+0x6E8).",
        target: Target::Field { at: 0x6E8, kind: Kind::I32 },
        choices: QUALITY,
        when: When::Start("physics solver buffers are allocated at start"),
        env: Some("LARP_PHYSICS_QUALITY"),
    },
    Setting {
        key: "ai_behavior_quality",
        page: Page::Picture,
        label: "AI behavior quality",
        about: "NPC AI behavior simulation complexity tier (fwAiSettings+0x688).",
        target: Target::Field { at: 0x688, kind: Kind::I32 },
        choices: QUALITY,
        when: When::Now,
        env: Some("LARP_AI_BEHAVIOR"),
    },
    Setting {
        key: "ai_components_quality",
        page: Page::Picture,
        label: "AI components quality",
        about: "NPC AI subsystem component fidelity tier (fwAiSettings+0x68C).",
        target: Target::Field { at: 0x68C, kind: Kind::I32 },
        choices: QUALITY,
        when: When::Now,
        env: Some("LARP_AI_COMPONENTS"),
    },
    Setting {
        key: "ai_motion_quality",
        page: Page::Picture,
        label: "AI motion quality",
        about: "NPC locomotion and pathfinding motion update quality (fwAiSettings+0x690).",
        target: Target::Field { at: 0x690, kind: Kind::I32 },
        choices: QUALITY,
        when: When::Now,
        env: Some("LARP_AI_MOTION"),
    },
    Setting {
        key: "ai_timeslicing_quality",
        page: Page::Picture,
        label: "AI timeslicing quality",
        about: "Controls how aggressively distant AI ticks are timesliced (fwAiSettings+0x694).",
        target: Target::Field { at: 0x694, kind: Kind::I32 },
        choices: QUALITY,
        when: When::Now,
        env: Some("LARP_AI_TIMESLICING"),
    },
    Setting {
        key: "audio_voice_budget",
        page: Page::Picture,
        label: "Audio voice budget",
        about: "Concurrent audio voice pool budget tier (fwAudioQualitySettings+0x6A8).",
        target: Target::Field { at: 0x6A8, kind: Kind::I32 },
        choices: QUALITY,
        when: When::Start("audio voice pools are sized at start"),
        env: Some("LARP_AUDIO_VOICES"),
    },
    Setting {
        key: "audio_ambisonic_budget",
        page: Page::Picture,
        label: "Audio ambisonic budget",
        about: "Spatial ambisonic soundfield channel budget tier (fwAudioQualitySettings+0x6AC).",
        target: Target::Field { at: 0x6AC, kind: Kind::I32 },
        choices: QUALITY,
        when: When::Start("audio spatial buses are sized at start"),
        env: Some("LARP_AUDIO_AMBISONIC"),
    },
    Setting {
        key: "audio_env_groups",
        page: Page::Picture,
        label: "Audio environment groups",
        about: "Acoustic environment occlusion group budget (fwAudioQualitySettings+0x6B0).",
        target: Target::Field { at: 0x6B0, kind: Kind::I32 },
        choices: QUALITY,
        when: When::Start("audio environment groups are built at start"),
        env: Some("LARP_AUDIO_ENV_GROUPS"),
    },
    Setting {
        key: "audio_env_metrics",
        page: Page::Picture,
        label: "Audio environment metrics",
        about: "Acoustic ray/reflection metrics update fidelity (fwAudioQualitySettings+0x6B4).",
        target: Target::Field { at: 0x6B4, kind: Kind::I32 },
        choices: QUALITY,
        when: When::Start("audio metrics buffers are sized at start"),
        env: Some("LARP_AUDIO_ENV_METRICS"),
    },
    Setting {
        key: "audio_low_freq_update",
        page: Page::Picture,
        label: "Audio low-freq update",
        about: "Enables low-frequency acoustic environment refresh updates (fwAudioQualitySettings+0x6B8).",
        target: Target::Field { at: 0x6B8, kind: Kind::Bool },
        choices: SWITCH,
        when: When::Now,
        env: Some("LARP_AUDIO_LF_UPDATE"),
    },
    // ---- Wave D3.6: Advanced Options — Display, Presets, Memory, CPU, HUD, System & Diagnostics ----
    ours(
        "console_preset",
        "Console preset",
        "Master baseline console profile preference saved for launcher and resolution rules (Series S / Series X / PS5 Pro).",
        Ours::ConsolePreset,
        &[c("series-s", 0.0), c("series-x", 1.0), c("ps5-pro", 2.0)],
        When::Start("console profile baseline is selected before title boot"),
        Some("LARP_CONSOLE_PROFILE"),
    ),
    ours(
        "output_resolution",
        "Output resolution",
        "Output resolution persisted in settings.ini (used when LARP_RESOLUTION is not overridden by launcher).",
        Ours::OutputResolution,
        &[
            c("1280x720", size(1280, 720)),
            c("1600x900", size(1600, 900)),
            c("1920x1080", size(1920, 1080)),
            c("1920x1200", size(1920, 1200)),
            c("2560x1080", size(2560, 1080)),
            c("2560x1440", size(2560, 1440)),
            c("2560x1600", size(2560, 1600)),
            c("3440x1440", size(3440, 1440)),
            c("3840x2160", size(3840, 2160)),
        ],
        When::Start("back buffers and render targets are sized once at start"),
        None,
    ),
    ours(
        "window_mode_ex",
        "Window mode",
        "Presentation mode: Borderless, Fullscreen, or Windowed.",
        Ours::WindowModeEx,
        &[c("borderless", 0.0), c("fullscreen", 1.0), c("windowed", 2.0)],
        When::Now,
        None,
    ),
    ours(
        "monitor_output",
        "Monitor",
        "Selects which connected display monitor hosts the game window.",
        Ours::MonitorOutput,
        &[c("auto", 0.0), c("#1", 1.0), c("#2", 2.0), c("#3", 3.0), c("#4", 4.0)],
        When::Now,
        Some("LARP_MONITOR"),
    ),
    ours(
        "vsync",
        "V-Sync",
        "Synchronizes swapchain presentation to display refresh (maps to sync_interval 0 / 1).",
        Ours::Vsync,
        SWITCH,
        When::Now,
        None,
    ),
    ours(
        "anisotropic_filtering",
        "Anisotropic filtering",
        "Sharpens oblique textures such as roads and walls (Off / 2x / 4x / 8x / 16x).",
        Ours::AnisoSamples,
        &[c("off", 0.0), c("2x", 2.0), c("4x", 4.0), c("8x", 8.0), c("16x", 16.0)],
        When::Start("sampler descriptions are compiled when the renderer starts"),
        Some("LARP_ANISO"),
    ),
    ours(
        "anisotropic_scope",
        "Anisotropic scope",
        "Smart filters world samplers at 16x and secondary clamped at 8x; Repeating/All/Off adjust breadth.",
        Ours::AnisoScope,
        &[c("smart", 0.0), c("repeating", 1.0), c("all", 2.0), c("off", 3.0)],
        When::Start("sampler scope is chosen when the renderer starts"),
        Some("LARP_ANISO_SCOPE"),
    ),
    ours(
        "high_res_shadows",
        "High-resolution shadows",
        "Feeds raw unblurred shadow traces to DLSS Ray Reconstruction for sharper edges (off / sun / both).",
        Ours::RawShadows,
        &[c("off", 0.0), c("sun", 1.0), c("both", 2.0)],
        When::Start("raw shadow shaders are loaded when the renderer starts"),
        Some("LARP_RAW_SHADOWS"),
    ),
    ours(
        "vram_budget_cap",
        "VRAM budget cap",
        "Live local VRAM ceiling used by the dynamic budgeter and mip-0 shedder to avoid PCIe spill.",
        Ours::VramBudgetCap,
        &[
            c("auto", 0.0),
            c("5.0 GB", 5120.0),
            c("5.5 GB", 5632.0),
            c("5.75 GB", 5888.0),
            c("6.0 GB", 6144.0),
            c("8.0 GB", 8192.0),
            c("12.0 GB", 12288.0),
            c("16.0 GB", 16384.0),
        ],
        When::Now,
        Some("PROSECCO_VRAM_CAP_MB"),
    ),
    ours(
        "stream_pool_budget",
        "Stream pool budget",
        "Maximum streaming pool target in MiB on >=14 GiB cards (Auto keeps safe >=2000 MB floor).",
        Ours::StreamPoolBudget,
        &[
            c("auto", 0.0),
            c("2048 MB", 2048.0),
            c("2560 MB", 2560.0),
            c("3072 MB", 3072.0),
            c("4096 MB", 4096.0),
            c("6144 MB", 6144.0),
            c("8192 MB", 8192.0),
        ],
        When::Start("the streaming pool is sized once at graphics init"),
        None,
    ),
    ours(
        "cpu_thread_placement",
        "CPU thread placement",
        "Topology-aware core placement for engine, render, and background job pools.",
        Ours::CpuPlacement,
        &[c("auto", 0.0), c("split", 1.0), c("fast", 2.0), c("primary", 3.0), c("free", 4.0)],
        When::Start("thread placement masks are applied as engine threads start"),
        Some("LARP_CORES"),
    ),
    ours(
        "keep_pipelines_in_memory",
        "Keep pipelines in memory",
        "Retains compiled DX12 PSOs in RAM to avoid repeat hitching (auto uses GPU VRAM tier).",
        Ours::KeepPipelinesInRam,
        &[c("auto", 0.0), c("on", 1.0), c("off", 2.0)],
        When::Start("pipeline residency policy is set when the renderer starts"),
        Some("LARP_COLD_PSO_EVICT_MODE"),
    ),
    ours(
        "async_pipeline_compile",
        "Async pipeline compilation",
        "On waits cleanly on background pipeline compile with zero skipped draws; Off skips missing draws.",
        Ours::AsyncPipelineCompile,
        SWITCH,
        When::Start("pipeline wait policy is set when the renderer starts"),
        Some("LARP_PC_RENDER_WAIT_MODE"),
    ),
    ours(
        "fg_proxy",
        "Frame generation proxy",
        "Controls swapchain proxy synchronization when using DLSS/FSR/XeSS frame generation.",
        Ours::FgProxy,
        &[c("auto", 0.0), c("on", 1.0), c("off", 2.0)],
        When::Start("swapchain proxy mode is chosen at startup"),
        Some("LARP_FG_PROXY"),
    ),
    ours(
        "hud_overlay",
        "HUD overlay (F9)",
        "Sets live F9 performance, VRAM, and runtime telemetry panel visibility (off / simple / full).",
        Ours::HudOverlay,
        &[c("off", 0.0), c("simple", 1.0), c("full", 2.0)],
        When::Now,
        None,
    ),
    ours(
        "hud_frame_graph",
        "HUD: Frame time graph",
        "Shows or hides the real-time frame-time sparkline inside the F9 overlay.",
        Ours::HudFrameGraph,
        SWITCH,
        When::Now,
        None,
    ),
    ours(
        "hud_cpu_bars",
        "HUD: CPU/GPU/RAM bars",
        "Shows or hides CPU, GPU, and RAM utilization meters inside the F9 overlay.",
        Ours::HudCpuBars,
        SWITCH,
        When::Now,
        None,
    ),
    ours(
        "hud_vram_pools",
        "HUD: VRAM pool breakdown",
        "Shows or hides per-pool local and shared VRAM usage breakdown inside the F9 overlay.",
        Ours::HudVramPools,
        SWITCH,
        When::Now,
        None,
    ),
    ours(
        "hud_storage_stats",
        "HUD: Limiter & load alerts",
        "Shows or hides the live bottleneck advisor and loading/memory alert section in F9.",
        Ours::HudStorageStats,
        SWITCH,
        When::Now,
        None,
    ),
    ours(
        "hud_pipeline_stats",
        "HUD: Pipeline counters",
        "Shows or hides compiled pipeline count and footer telemetry inside the F9 overlay.",
        Ours::HudPipelineStats,
        SWITCH,
        When::Now,
        None,
    ),
    ours(
        "game_language",
        "Language",
        "Selects in-game UI and subtitle locale (Auto uses Windows locale).",
        Ours::GameLanguage,
        &[
            c("auto", 0.0),
            c("en-US", 1.0),
            c("es-ES", 2.0),
            c("fr-FR", 3.0),
            c("de-DE", 4.0),
            c("it-IT", 5.0),
            c("pt-BR", 6.0),
            c("ru-RU", 7.0),
            c("pl-PL", 8.0),
            c("ja-JP", 9.0),
            c("ko-KR", 10.0),
            c("zh-CN", 11.0),
            c("zh-TW", 12.0),
        ],
        When::Start("the game queries system locale once at boot"),
        Some("LARP_GAME_LANGUAGE"),
    ),
    ours(
        "audio_output_device",
        "Audio output",
        "Selects preferred Windows audio output endpoint slot (default uses system default).",
        Ours::AudioOutput,
        &[c("default", 0.0), c("#1", 1.0), c("#2", 2.0), c("#3", 3.0), c("#4", 4.0)],
        When::Start("audio output endpoint is bound when sound initializes"),
        Some("LARP_AUDIO_DEVICE"),
    ),
    ours(
        "controller_backend",
        "Controller backend",
        "Chooses live gamepad backend priority: Auto, XInput, DualSense HID, or SDL.",
        Ours::ControllerBackend,
        &[c("auto", 0.0), c("xinput", 1.0), c("dualsense-hid", 2.0), c("sdl", 3.0)],
        When::Now,
        Some("LARP_CONTROLLER_BACKEND"),
    ),
    ours(
        "raw_mouse_input",
        "Raw mouse input",
        "Uses 1:1 WM_INPUT raw mouse deltas bypassing Windows pointer scaling.",
        Ours::RawMouseInput,
        SWITCH,
        When::Now,
        Some("LARP_RAW_MOUSE"),
    ),
    ours(
        "skipped_draw_logging",
        "Skipped draw logging",
        "Logs draw calls skipped due to missing or pending pipeline states in launcher.log.",
        Ours::SkippedDrawLogging,
        SWITCH,
        When::Now,
        Some("LARP_LOG_SKIPPED_DRAWS"),
    ),
    ours(
        "crash_dump_capture",
        "Crash dump capture",
        "Writes thread stack dumps and crash diagnostics on fatal exception or 30s hang.",
        Ours::CrashDumpCapture,
        SWITCH,
        When::Now,
        Some("LARP_CRASH_DUMP"),
    ),
    ours(
        "shader_cache_action",
        "Shader cache management",
        "Keep leaves cache intact; Clear or Rebuild purges cache/pipelines/pc on next boot.",
        Ours::ShaderCacheAction,
        &[c("keep", 0.0), c("clear on restart", 1.0), c("rebuild on restart", 2.0)],
        When::Start("shader cache maintenance executes before pipeline load"),
        None,
    ),
    ours(
        "settings_profile_action",
        "Import / reset profile",
        "Keep leaves settings untouched; 6GB Series S 1:1 or Reset applies clean baseline immediately.",
        Ours::ImportProfile,
        &[c("keep", 0.0), c("6gb-series-s", 1.0), c("reset-defaults", 2.0)],
        When::Now,
        None,
    ),
    // ---- Wave D3.7: 9 Assembly-Verified Graphics Sub-Pass Controls (b99f876b) ----
    ours(
        "sun_shadow_resolution",
        "Sun shadow resolution",
        "Sun shadow cascade map resolution (1280 Series S / 1536 / 2048 / 4096).",
        Ours::SunShadowResolution,
        &[c("1280", 1.0), c("1536", 0.0), c("2048", 2.0), c("4096", 3.0)],
        When::Reset,
        Some("LARP_SUN_SHADOW_RES"),
    ),
    ours(
        "bounced_light_detail",
        "GI resolution",
        "Ray-traced GI screen probe density & radiance clipmaps (bounced light).",
        Ours::GiResolution,
        QUALITY,
        When::Start("GI screen-probe and radiance clipmap buffers are sized at startup"),
        Some("LARP_GI_RESOLUTION"),
    ),
    ours(
        "gi_update_rate",
        "GI update rate",
        "GI probe refresh (default=Series S; 50%/25%=faster; fast=+50% GI).",
        Ours::GiUpdateRate,
        &[c("every frame", 0.0), c("reduced 50%", 1.0), c("reduced 25%", 2.0), c("fast", 3.0)],
        When::Now,
        Some("LARP_GI_UPDATE_RATE"),
    ),
    ours(
        "cloud_shadows",
        "Cloud shadows",
        "Volumetric cloud shadow map size (512 Series S / 768 / 1536 / 2048).",
        Ours::CloudShadows,
        &[c("512", 512.0), c("768", 768.0), c("1536", 1536.0), c("2048", 2048.0)],
        When::Start("cloud shadow maps are allocated when volumetric lighting initializes"),
        Some("LARP_CLOUD_SHADOWS"),
    ),
    ours(
        "full_res_reflections",
        "Full-res reflections",
        "Renders RT reflections at full internal res instead of half resolution.",
        Ours::FullResReflections,
        SWITCH,
        When::Start("reflection render targets and tile lists are sized at startup"),
        Some("LARP_FULL_RES_REFLECTIONS"),
    ),
    ours(
        "highlights_in_reflections",
        "Highlights in reflections",
        "Enables bright local specular highlights inside RT reflections (live).",
        Ours::HighlightsInReflections,
        SWITCH,
        When::Now,
        Some("LARP_REFLECTION_HIGHLIGHTS"),
    ),
    ours(
        "rt_denoiser_quality",
        "RT denoiser quality",
        "Spatial/temporal RT reflection denoiser (auto-yields to DLSS RR).",
        Ours::RtDenoiserQuality,
        &[c("low", 0.0), c("medium", 1.0), c("high", 2.0), c("off", 3.0)],
        When::Now,
        Some("LARP_RT_DENOISER"),
    ),
    ours(
        "glass_blur_refraction",
        "Glass blur & refraction",
        "Toggles RAGE's 2-tier glass blur & refraction pass (0=off, 2=on).",
        Ours::GlassBlurRefraction,
        &[c("low", 0.0), c("high", 2.0)],
        When::Now,
        Some("LARP_GLASS_BLUR"),
    ),
    ours(
        "wake_distance",
        "Wake distance",
        "Water wake & tessellation distance (128m default / 192m / 256m).",
        Ours::WakeDistance,
        &[c("128m", 0.0), c("192m", 1.0), c("256m", 2.0), c("256m ultra", 3.0)],
        When::Now,
        Some("LARP_WAKE_DISTANCE"),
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
    fn the_frame_rate_cap_offers_the_rates_the_launcher_does() {
        let def = SETTINGS.iter().find(|s| s.key == "frame_rate").unwrap();
        let rates: Vec<f64> = def.choices.iter().map(|c| c.value).collect();
        assert_eq!(rates, [20.0, 30.0, 40.0, 60.0, 80.0, 100.0, 120.0, 144.0, 240.0]);
        for c in def.choices {
            assert_eq!(c.text.parse::<f64>().unwrap(), c.value);
        }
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
                assert!(w * 10 == h * 16 || [(3440, 1440), (5120, 2160)].contains(&(w, h)), "{w}x{h}");
                assert!((640..=7680).contains(&w) && (360..=4320).contains(&h));
            }
        }
        assert_eq!(ui_plane(2560, 1600), (3840, 2400));
        assert_eq!(ui_plane(1920, 1200), (3840, 2400));
        assert_eq!(ui_plane(3840, 2400), (3878, 2424));
        assert_eq!(ui_plane(5120, 2160), (5171, 2182));
        assert_eq!(ui_plane(1920, 1080), (3840, 2160));
        assert_eq!(output_choice(" 2560x1600 "), Some((2560, 1600)));
        assert!(!title_lists(2560, 1600));
        assert_eq!(output_choice("3441x1440"), None);
    }

    #[test]
    fn ultrawide_preset_requests_the_any_resolution_patches_at_launch() {
        let def = SETTINGS.iter().find(|s| s.key == "resolution").unwrap();
        assert!(def.at_launch());
        assert_eq!(def.env, Some("LARP_RESOLUTION"));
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
        assert_eq!(def.env, Some("LARP_PANEL_SCALE"));
        assert!(def.label.len() < 32 && lines(def.about, 74) <= 2);
        assert_eq!(def.choices.len(), 5);
        for (choice, percent) in def.choices.iter().zip([75, 100, 125, 150, 200]) {
            assert_eq!(choice.text, format!("{percent}%"));
            assert_eq!(choice.value, f64::from(percent) / 100.0);
        }
    }

    /// Tequila's table, as its own crate has it.
    #[allow(dead_code)]
    #[path = "../../../../../../crates/larp-game/src/settings.rs"]
    mod tequila;

    #[test]
    fn tequilas_rows_come_first_and_are_the_truth() {
        // Its renderer reads these once, at the start; here they count at once, and say so.
        let live = ["depth_of_field", "vignette", "dark_edges", "heat_haze"];
        // Which files are wanted (Frame Warp needs none here), and that it is changed at once.
        let said_otherwise = ["frame_generator", "frame_warp", "frame_warp_reach"];
        assert!(SETTINGS.len() > tequila::SETTINGS.len());
        assert_eq!(TEQUILAS, tequila::SETTINGS.len());
        for (ours, theirs) in SETTINGS.iter().zip(tequila::SETTINGS) {
            let key = theirs.key;
            assert_eq!((ours.key, ours.label, ours.env), (key, theirs.label, theirs.env));
            assert_eq!(format!("{:?}", ours.page), format!("{:?}", theirs.page), "{key}");
            assert_eq!(format!("{:?}", ours.target), format!("{:?}", theirs.target), "{key}");
            assert_eq!(ours.target.layer_default(), theirs.target.layer_default(), "{key}");
            assert_eq!(ours.target.in_block(), theirs.target.in_block(), "{key}");
            let values: Vec<_> = theirs.choices.iter().map(|c| (c.text, c.value)).collect();
            assert_eq!(ours.choices.iter().map(|c| (c.text, c.value)).collect::<Vec<_>>(), values, "{key}");
            if live.contains(&key) {
                assert_eq!(ours.when, When::Now, "{key}");
            } else {
                assert_eq!(format!("{:?}", ours.when), format!("{:?}", theirs.when), "{key}");
                assert!(said_otherwise.contains(&key) || ours.about == theirs.about, "{key}");
            }
        }
    }

    /// (No value of ours could be taken for one of Tequila's.)
    #[test]
    fn the_rows_after_them_are_unknown_to_tequila() {
        for ours in &SETTINGS[tequila::SETTINGS.len()..] {
            assert!(tequila::SETTINGS.iter().all(|s| s.key != ours.key), "{}", ours.key);
        }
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

    #[test]
    fn the_screen_effects_keep_the_titles_look_unless_asked() {
        let keys = ["depth_of_field", "vignette", "aim_vignette", "dark_edges", "heat_haze"];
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
            assert_eq!(s.env, Some(format!("LARP_{}", key.to_ascii_uppercase()).as_str()), "{key}");
            assert!(lines(s.about, 74) <= 2, "{key}: {}", s.about);
        }
    }

    #[test]
    fn wave_d29_rage_pass_cvars_exist_with_series_s_defaults() {
        assert!(!PICTURE_RAGE_PASS_KEYS.is_empty());
        for &key in PICTURE_RAGE_PASS_KEYS {
            assert!(is_rage_pass_cvar(key), "{key}");
            let s = SETTINGS[..TEQUILAS].iter().find(|s| s.key == key).expect(key);
            assert!(matches!(s.target, Target::Field { .. }), "{key} must map to a real RAGE block field");
            assert_eq!(s.target.layer_default(), None, "{key} must preserve native Series S / title default");
            assert!(s.choices.len() >= 2, "{key}");
        }
        assert!(!is_rage_pass_cvar("bounced_light_detail"));
    }

    #[test]
    fn wave_d36_advanced_options_all_decoded_fields_and_controls_are_valid() {
        assert_eq!(ADVANCED_OPTIONS_KEYS.len(), 61);
        let mut field_offsets = std::collections::BTreeSet::new();
        for s in SETTINGS {
            if let Target::Field { at, .. } = s.target {
                assert!(at < BLOCK_SIZE, "{} out of 0x6F8 block", s.key);
                assert!(field_offsets.insert(at), "duplicate CSettings field offset {at:#x} on {}", s.key);
            }
        }
        for &key in ADVANCED_OPTIONS_KEYS {
            assert!(is_advanced_option(key), "{key}");
            let s = SETTINGS[TEQUILAS..].iter().find(|s| s.key == key).unwrap_or_else(|| panic!("{key} missing after TEQUILAS"));
            assert!(s.choices.len() >= 2, "{key} needs >= 2 choices");
            assert!(s.label.chars().count() <= 30, "{key} label too wide: {}", s.label);
            assert!(lines(s.about, 74) <= 2, "{key} about > 2 lines: {}", s.about);
            if let Target::Field { at, .. } = s.target {
                assert!((0x450..BLOCK_SIZE).contains(&at), "{key} offset {at:#x} outside fwSystemSettingsCollection");
                assert_eq!(s.target.layer_default(), None, "{key} must preserve native title default");
            }
        }
    }

    #[test]
    fn wave_d37_all_9_subpass_knobs_have_exact_retail_values() {
        let find = |k: &str| SETTINGS[TEQUILAS..].iter().find(|s| s.key == k).unwrap_or_else(|| panic!("{k} missing"));
        // 1. Sun shadow resolution matches retail rdata+0x63deff8 = [1536, 1280, 2048, 4096].
        let sun = find("sun_shadow_resolution");
        let sun_pairs: Vec<_> = sun.choices.iter().map(|c| (c.text, c.value)).collect();
        assert_eq!(sun_pairs, vec![("1280", 1.0), ("1536", 0.0), ("2048", 2.0), ("4096", 3.0)]);
        assert_eq!(sun.when, When::Reset);
        // 2. GI resolution (bounced_light_detail).
        assert_eq!(find("bounced_light_detail").choices.len(), 4);
        // 3. GI update rate (live).
        assert_eq!(find("gi_update_rate").when, When::Now);
        // 4. Cloud shadows (512/768/1536/2048).
        let clouds: Vec<_> = find("cloud_shadows").choices.iter().map(|c| c.value).collect();
        assert_eq!(clouds, vec![512.0, 768.0, 1536.0, 2048.0]);
        // 5-7. Reflections & denoiser.
        assert_eq!(find("full_res_reflections").choices, SWITCH);
        assert_eq!(find("highlights_in_reflections").when, When::Now);
        assert_eq!(find("rt_denoiser_quality").when, When::Now);
        // 8. Glass blur (strictly 2-tier 0 / 2).
        let glass: Vec<_> = find("glass_blur_refraction").choices.iter().map(|c| (c.text, c.value)).collect();
        assert_eq!(glass, vec![("low", 0.0), ("high", 2.0)]);
        // 9. Wake distance (0..=3; retail RAGE +0x60c switch 0x5b83070 crashes on negative values).
        let wake: Vec<_> = find("wake_distance").choices.iter().map(|c| (c.text, c.value)).collect();
        assert_eq!(wake, vec![("128m", 0.0), ("192m", 1.0), ("256m", 2.0), ("256m ultra", 3.0)]);
        assert!(wake.iter().all(|(_, v)| *v >= 0.0));
    }
}
