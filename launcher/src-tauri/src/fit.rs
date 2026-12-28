//! The fit check: what this PC has, and three sets of settings to start from.
//! One row is tuned on a real card (the RTX 4050 Laptop, 6 GB); every other one
//! is worked out from it, and says so. Memory picks the textures, the chip's
//! speed (`speed.rs`) picks everything the chip has to draw, and the rest of
//! the PC has its say after that. [`FitCheck::facts`] tells which part decided
//! what. Unknown cards get a careful set, never an error, and what cannot be
//! read changes nothing.

use serde::Serialize;

use crate::{Config, Reply, budget, hardware::Hardware, processor, settings::Values, speed::{self, Pace}};

/// How much the picks stand on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Standing {
    /// The card Prosecco is built and played on.
    Tuned,
    /// Worked out from the card's memory and speed.
    Estimate,
    /// The card is unknown or too old: a careful start.
    Guess,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Pick {
    pub id: &'static str,
    pub settings: Values,
    pub console: &'static str,
    pub resolution: String,
    /// "standard", "lite", "beer", "reblur", "reblur_rr" or "plus": how reflections are drawn.
    pub beer_mode: &'static str,
    pub stream_budget: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub card_budget: Option<u64>,
    pub play_template: bool,
    pub standing: Standing,
    /// Of the runtime's own memory model, in GB.
    pub needs_gb: f32,
    /// "fits", "tight" or "over", against the engine's own line.
    pub verdict: &'static str,
}

/// One part of the PC and what it decided in the recommended pick.
#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Fact {
    /// "card", "memory", "processor", "ram", "drive", "screen", "scheduling"
    /// or "battery".
    pub part: &'static str,
    /// What it is, as people say it. Nothing when it could not be read.
    pub is: Option<String>,
    /// What there is to say about it: "good", or which trouble it has.
    pub state: &'static str,
    /// The settings it decided, by the names they are saved under.
    pub decided: Vec<(String, String)>,
    pub standing: Option<Standing>,
}

/// Where the game and its prepared files are.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Place {
    pub free_gb: Option<f64>,
    /// On an SSD, or nothing when Windows does not say.
    pub game_ssd: Option<bool>,
    pub cache_ssd: Option<bool>,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FitCheck {
    /// The card as people say it: "RTX 4050 Laptop".
    pub card: Option<String>,
    /// The size on the box, in GB.
    pub vram_gb: Option<u64>,
    /// What Windows lets one game use, about.
    pub budget_gb: f32,
    /// Where the engine starts letting textures go, a little under that.
    pub line_gb: f32,
    /// "processor", "memory" or "both": why the city is set quieter.
    pub held_back: Option<&'static str>,
    pub ram_gb: Option<u64>,
    pub cores: usize,
    pub standing: Standing,
    /// The card can trace rays in hardware, as far as its name tells.
    pub ray_tracing: Option<bool>,
    /// Other cards in this PC. The game uses `card`.
    pub others: Vec<String>,
    /// Free space where prepared files go.
    pub free_gb: Option<u64>,
    /// Every part that was looked at, the card first.
    pub facts: Vec<Fact>,
    /// Smoother, recommended, sharper.
    pub picks: [Pick; 3],
}

/// One pick, with "smoother" and "sharper" a step beside it. Only the 6 GB
/// row at [`Pace::Same`] has been played.
#[derive(Clone, Copy)]
struct Row {
    /// An index in [`MODES`].
    mode: usize,
    /// An index in [`TEXTURES`].
    textures: usize,
    /// Indices in [`DISTANCE`] and [`CROWDS`].
    distance: usize,
    crowds: usize,
    doubled: bool,
    /// An index in [`BEER`], for cards that can.
    beer: usize,
    /// The lighter picture chosen for the tuned card on 2026-12-24, in two
    /// halves: `quiet` spares the chip, `lean` the memory. NVIDIA cards get
    /// [`TRIMS`] for the first. Draw scale already moves `lod_scale` and
    /// `small_cull_threshold`: leave both out, or the city thins.
    quiet: bool,
    lean: bool,
    /// What the console's own engine settings start from. Series S unless
    /// this says otherwise.
    detail: Detail,
    /// Who makes the extra frames.
    generator: &'static str,
}

/// The engine's own settings, on top of the Series S profile. Changing the
/// profile itself would mean preparing the shaders again.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Detail {
    SeriesS,
    /// Less than Series S where it costs frames: an index in [`TRIMS`].
    Trimmed(usize),
    /// Series X, without the closer cars where the processor or the memory
    /// is short.
    SeriesX { cars: bool },
    Ps5Pro,
}

impl Detail {
    fn settings(self) -> Vec<(String, String)> {
        let list = |name: &str| {
            let lists: std::collections::BTreeMap<String, Values> =
                serde_json::from_str(include_str!("../../src/detail.json")).unwrap_or_default();
            lists.get(name).cloned().unwrap_or_default().into_iter()
        };
        match self {
            Self::SeriesS => Vec::new(),
            Self::Trimmed(step) => TRIMS[step].iter().map(|&(k, v)| (k.to_owned(), v.to_owned())).collect(),
            Self::SeriesX { cars } => list("seriesX").filter(|(key, _)| cars || key != "vehicle_hd_count").collect(),
            Self::Ps5Pro => list("ps5Pro").collect(),
        }
    }
}

const BEER: [&str; 3] = ["lite", "beer", "plus"];
const QUIET: [(&str, &str); 3] =
    [("shadow_soft_shadows", "low"), ("grass_lod", "0.25"), ("shadow_particle_shadows", "off")];
/// What gives way, a step more for every slower group of chips. Only what
/// Series S still draws above the lowest: its reflections, volumetric light,
/// lamp shadows and tessellation are there already. The order is what the same
/// settings cost in Red Dead Redemption 2, an older game on the same engine:
/// water a third of the frame rate, grass much, sun shadows 8%, parallax 4 to
/// 5%, soft shadows and light a few. In this game nobody has timed them. The
/// tuned card has been played with variable-rate shading, no particle shadows,
/// low soft and sun shadows and short grass. Low waves can cost the water its
/// ripples, so only the last step has them: the slowest chips, and the smoother
/// pick of the group above. The two steps before name the title's own medium, so
/// that a pick also undoes the low of an earlier one.
const TRIMS: [&[(&str, &str)]; 4] = [
    &[("vrs_enabled", "on"), ("shadow_particle_shadows", "off")],
    &[
        ("vrs_enabled", "on"), ("shadow_particle_shadows", "off"), ("shadow_soft_shadows", "medium"), ("grass_lod", "0.5"),
        ("water_simulation_quality", "medium"), ("water_surface_wave_sim_quality", "medium"),
    ],
    &[
        ("vrs_enabled", "on"), ("shadow_particle_shadows", "off"), ("shadow_soft_shadows", "low"), ("grass_lod", "0.25"),
        ("water_simulation_quality", "medium"), ("water_surface_wave_sim_quality", "medium"),
        ("directional_shadow_quality", "low"), ("pom_quality", "low"),
    ],
    &[
        ("vrs_enabled", "on"), ("shadow_particle_shadows", "off"), ("shadow_soft_shadows", "low"), ("grass_lod", "0.25"),
        ("water_simulation_quality", "low"), ("water_surface_wave_sim_quality", "low"),
        ("directional_shadow_quality", "low"), ("pom_quality", "low"),
        ("water_lighting_quality", "medium"), ("particle_quality", "low"), ("lighting_quality", "low"),
        ("global_illumination_quality", "low"),
    ],
];
const LEAN: (&str, &str) = ("texture_streaming_quality", "low");
/// The streaming budget that goes with [`LEAN`], in MB.
const LEAN_STREAM: u64 = 2560;

const MODES: [&str; 4] = ["performance", "balanced", "quality", "ultra quality"];
const TEXTURES: [&str; 3] = ["full", "1 level down", "2 levels down"];
const DISTANCE: [&str; 6] = ["50%", "60%", "70%", "80%", "90%", "100%"];
const CROWDS: [&str; 3] = ["50%", "75%", "100%"];
/// What other programs may hold of the card before it changes a pick, in GB.
const TAKEN_GB: f32 = 0.75;
/// The memory sizes that have a row, in GB.
const SIZES: [u64; 5] = [4, 6, 8, 10, 12];

impl Row {
    /// `size` is an index in [`SIZES`]; `wide` is an output above 1080p.
    fn of(size: usize, wide: bool, pace: Pace) -> Self {
        let small = SIZES[size] < 6;
        let pace = if small { Pace::Below } else { pace };
        let (mode, distance, crowds) = match pace {
            Pace::Below => (0, 0, 0),
            // What the tuned card plays at.
            Pace::Same => (1, 0, 1),
            Pace::Ahead => (1, 2, 1),
            Pace::Fast => (2, 3, 1),
            Pace::Top => (2, 5, 2),
        };
        let textures = match SIZES[size] {
            4 | 6 => 2,
            8 => usize::from(wide),
            _ => 0,
        };
        Row {
            mode, textures, distance, crowds,
            // Extra frames cost real ones, and there are none to spare here.
            doubled: pace != Pace::Below,
            beer: usize::from(pace != Pace::Below),
            quiet: pace <= Pace::Same,
            lean: SIZES[size] < 8,
            detail: Detail::SeriesS,
            generator: "xess",
        }
    }

    /// What NVIDIA cards get for the chip and its memory. `near`: only just
    /// faster than the tuned card.
    fn detailed(self, vram_gb: u64, pace: Pace, near: bool, cars: bool) -> Self {
        let detail = match pace {
            Pace::Below => Detail::Trimmed(3),
            Pace::Same => Detail::Trimmed(2),
            Pace::Ahead => Detail::Trimmed(usize::from(near)),
            Pace::Fast | Pace::Top if vram_gb >= 10 => Detail::SeriesX { cars },
            _ => Detail::SeriesS,
        };
        Row { detail, quiet: false, ..self }
    }

    fn fewer_textures(self) -> Self {
        Row { textures: (self.textures + 1).min(TEXTURES.len() - 1), ..self }
    }

    fn smoother(self) -> Self {
        Row {
            mode: self.mode.saturating_sub(1), distance: self.distance.saturating_sub(1), beer: 0,
            detail: match self.detail {
                Detail::Trimmed(step) => Detail::Trimmed((step + 1).min(TRIMS.len() - 1)),
                _ => Detail::SeriesS,
            },
            ..self
        }
    }

    /// `most`: a chip and memory that can take what PS5 Pro shows.
    fn sharper(self, most: bool) -> Self {
        Row {
            detail: match self.detail {
                _ if most => Detail::Ps5Pro,
                Detail::Trimmed(0) => Detail::SeriesS,
                Detail::Trimmed(_) => Detail::Trimmed(0),
                detail => detail,
            },
            mode: (self.mode + 1).min(MODES.len() - 1), beer: (self.beer + 1).min(BEER.len() - 1),
            quiet: false, lean: false, ..self
        }
    }

    fn settings(self, upscaler: Upscaler) -> Values {
        let mut out = Values::from(
            [
                ("upscaler", upscaler.name()),
                ("upscaler_mode", MODES[self.mode]),
                ("texture_detail", TEXTURES[self.textures]),
                ("draw_scale", DISTANCE[self.distance]),
                ("crowd_density", CROWDS[self.crowds]),
                ("traffic_density", CROWDS[self.crowds]),
                ("frame_rate", "60"),
                ("ray_reconstruction", if upscaler == Upscaler::Dlss { "on" } else { "off" }),
                ("frame_generation", if self.doubled { "2x" } else { "off" }),
            ]
            .map(|(k, v)| (k.to_owned(), v.to_owned())),
        );
        let own = |(k, v): (&str, &str)| (k.to_owned(), v.to_owned());
        out.extend(self.quiet.then_some(QUIET).into_iter().flatten().map(own));
        out.extend(self.detail.settings());
        out.extend(self.lean.then_some(LEAN).map(own));
        if self.doubled {
            let by = if upscaler == Upscaler::Fsr { "fsr" } else { self.generator };
            out.insert("frame_generator".into(), by.into());
        }
        if upscaler == Upscaler::Dlss {
            out.insert("reflex".into(), "on".into());
        }
        out
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Upscaler {
    Dlss,
    Fsr,
    Xess,
}

impl Upscaler {
    fn name(self) -> &'static str {
        match self {
            Self::Dlss => "dlss",
            Self::Fsr => "fsr",
            Self::Xess => "xess",
        }
    }
}

/// The engine's line under the budget: `cardmem::Figures::target`.
pub(crate) fn safe_gb(budget: f32) -> f32 {
    let margin = if budget < 10.0 { (budget / 12.0).max(0.375) } else { (budget / 32.0).max(0.15625) };
    (budget - margin).max(0.0)
}

pub(crate) fn verdict(needs: f32, line: f32) -> &'static str {
    if line <= 0.0 {
        "unknown"
    } else if needs > line {
        "over"
    } else if needs > line - 0.25 {
        "tight"
    } else {
        "fits"
    }
}

/// The memory on the card's box. DXGI reports a little less.
fn boxed_gb(bytes: usize) -> u64 {
    let mib = (bytes >> 20) as u64;
    [4u64, 6, 8, 10, 11, 12, 16, 20, 24, 32, 48]
        .into_iter()
        .rfind(|gb| mib + (gb * 1024).div_ceil(20) >= gb * 1024)
        .unwrap_or(mib / 1024)
}

/// "NVIDIA GeForce RTX 4050 Laptop GPU" is "RTX 4050 Laptop" to people.
fn short_name(name: &str) -> String {
    let cut = ["NVIDIA", "GeForce", "AMD", "Radeon", "Graphics", "GPU", "(TM)", "(R)", "Intel"];
    let mut short = name.split('\0').next().unwrap_or_default().to_owned();
    for word in cut {
        short = short.replace(word, "");
    }
    let short = short.split_whitespace().collect::<Vec<_>>().join(" ");
    if short.len() < 3 { name.trim().to_owned() } else { short }
}

const PLAY_TEMPLATE: &str = include_str!("../../src/graphics-template.json");

pub(crate) fn check(hw: &Hardware, config: &Config, place: Place) -> FitCheck {
    let name = hw.gpu.as_deref().map(str::trim).filter(|n| !n.is_empty());
    let several = name.is_some_and(|n| n.contains(','));
    let vram_gb = hw.vram_bytes.filter(|&b| b > 0).map(boxed_gb);
    let rtx = name.is_some_and(|n| n.to_ascii_lowercase().contains("rtx"));
    let family = match (hw.vendor_id, hw.arch.as_str()) {
        (Some(0x10de), "turing" | "ampere" | "ada" | "blackwell") if rtx => Some(Upscaler::Dlss),
        (Some(0x1002), "rdna2" | "rdna3" | "rdna4") => Some(Upscaler::Fsr),
        (Some(0x8086), "arc") => Some(Upscaler::Xess),
        _ => None,
    }
    .filter(|_| !several);
    let known = family.zip(vram_gb).filter(|&(_, gb)| gb >= 4);
    let tuned = known.is_some_and(|(_, gb)| gb == 6)
        && name.is_some_and(|n| n.contains("RTX 4050"))
        && hw.gpu_laptop == Some(true);
    let nvidia = family == Some(Upscaler::Dlss);
    // A slow processor or little memory leaves less room for the city. Only
    // NVIDIA cards have been looked at that closely, so the others go by the
    // number of threads.
    let processor = hw.cpu_name.as_deref().map(processor::short).filter(|n| !n.is_empty());
    let listed = processor.as_deref().and_then(processor::slow);
    let slow = (2..8).contains(&hw.logical_cores) || (nvidia && listed == Some(true));
    let short = hw.ram_bytes.is_some_and(|b| b < 15 << 30);
    let healthy = hw.logical_cores >= 8 && !slow && !short;
    let standing = match known {
        Some(_) if tuned && healthy => Standing::Tuned,
        Some(_) => Standing::Estimate,
        None => Standing::Guess,
    };
    // An unknown card goes by its memory alone; an unknown size starts low.
    let size = SIZES.iter().rposition(|&s| vram_gb.is_some_and(|gb| gb >= s)).unwrap_or(0);
    let (width, height) = hw.display_width.zip(hw.display_height).unwrap_or((1920, 1080));
    let template_card = nvidia && matches!(vram_gb, Some(6 | 8));
    let template_size = template_card && u64::from(width) * 9 == u64::from(height) * 16;
    // The play template uses 1080p on 16:9 screens. Preserve the normal policy for other shapes.
    let (width, height) = if (SIZES[size] < 8 || template_size) && width > 1920 { (1920, height * 1920 / width) } else { (width, height) };
    let resolution = crate::hardware::default_resolution("series-s", Some((width, height))).to_owned();
    let wide = resolution.split_once('x').is_some_and(|(_, h)| h.parse::<u32>().is_ok_and(|h| h > 1200));
    // A card this list doesn't know is taken for the tuned one.
    let marks = name.and_then(|n| speed::of(&short_name(n), hw.gpu_laptop == Some(true)));
    let pace = Pace::of(marks, wide);
    let mut row = Row::of(size, wide, pace);
    let boxed = vram_gb.unwrap_or_default();
    if nvidia {
        row = row.detailed(boxed, pace, speed::near(marks, wide), !(slow || short));
    }
    if slow || short {
        let below = Row::of(size, wide, pace.below());
        (row.distance, row.crowds) = (below.distance, below.crowds);
    }
    let held_back = match (slow, short) {
        (true, true) => Some("both"),
        (true, false) => Some("processor"),
        (false, true) => Some("memory"),
        _ => None,
    };
    // V7 recommendation for a recognised renderer family. Runtime support is checked separately.
    row.doubled = known.is_some_and(|(_, gb)| gb >= 6);
    let own = nvidia && matches!(hw.arch.as_str(), "ada" | "blackwell") && row.doubled;
    if own && hw.gpu_scheduling == Some(true) {
        row.generator = "dlss";
    }
    // What read game files are kept on is read all the time while driving.
    let textures = row.textures;
    if place.cache_ssd == Some(false) {
        row = row.fewer_textures();
    }
    let by_drive = row.textures != textures;
    let mut budget_gb = budget::estimate(hw, config, &Values::new()).budget_gb;
    // Windows' own word on what is left, next to everything else that runs.
    // The two never agree to the megabyte, so only a real gap counts.
    let allowed = hw.vram_allowed_bytes.map(|b| b as f32 / (1u64 << 30) as f32);
    let taken = allowed.filter(|&gb| nvidia && gb < budget_gb - TAKEN_GB);
    budget_gb = taken.unwrap_or(budget_gb);
    let line_gb = safe_gb(budget_gb);
    let upscaler = family.unwrap_or(Upscaler::Fsr);
    let measure_pick = |id, settings, stream_budget, beer_mode: &'static str, standing, play_template, card_budget| {
        let mut with = config.clone();
        with.launch.console = "series-s".into();
        with.launch.resolution.clone_from(&resolution);
        with.launch.stream_budget = stream_budget;
        with.launch.beer_mode = beer_mode.into();
        if let Some(cap) = card_budget {
            with.launch.card_budget = Some(cap);
        }
        let fit = budget::estimate(hw, &with, &settings);
        Pick {
            id, settings, console: "series-s", resolution: resolution.clone(), beer_mode, stream_budget, card_budget, play_template, standing,
            needs_gb: fit.estimated_gb, verdict: verdict(fit.estimated_gb, if card_budget.is_some() { safe_gb(fit.budget_gb.min(budget_gb)) } else { line_gb }),
        }
    };
    let pick = |id, row: Row, standing| {
        let beer_mode = if upscaler == Upscaler::Dlss { BEER[row.beer] } else { "standard" };
        measure_pick(id, row.settings(upscaler), row.lean.then_some(LEAN_STREAM), beer_mode, standing, false, None)
    };
    // A big card has room to spare for them. Where the pick itself no longer
    // fits, the textures give way.
    let crowded = taken.is_some_and(|gb| pick("recommended", row, standing).needs_gb > gb);
    let textures = row.textures;
    if crowded {
        row = row.fewer_textures();
    }
    let by_others = row.textures != textures;
    let beside = if standing == Standing::Tuned { Standing::Estimate } else { standing };
    let recommended = if template_card && healthy && place.cache_ssd != Some(false) && budget_gb >= 4800.0 / 1024.0 {
        let template: serde_json::Value = serde_json::from_str(PLAY_TEMPLATE)
            .expect("embedded play template");
        let mut settings: Values = serde_json::from_value(template["settings"].clone()).expect("embedded play settings");
        let cap = None;
        let lean = boxed == 8 && (line_gb < 6.0 || hw.ram_bytes.is_some_and(|bytes| bytes <= 16 << 30));
        if boxed == 8 {
            settings.insert("upscaler_mode".into(), "quality".into());
            settings.insert("texture_streaming_quality".into(), if lean { "low" } else { "medium" }.into());
        }
        measure_pick("recommended", settings, lean.then_some(LEAN_STREAM), "reblur", standing, true, cap)
    } else if tuned {
        let mut settings = row.settings(upscaler);
        settings.insert("ray_reconstruction".into(), "off".into());
        measure_pick("recommended", settings, row.lean.then_some(LEAN_STREAM), "standard", standing, false, None)
    } else {
        pick("recommended", row, standing)
    };
    let picks = [
        pick("smoother", row.smoother(), beside),
        recommended,
        pick("sharper", row.sharper(nvidia && pace == Pace::Top && boxed >= 16), beside),
    ];
    let set = &picks[1];
    // Hands out every setting once, in the order the parts are asked.
    let mut left: Vec<(String, String)> = [("resolution", set.resolution.clone()), ("beerMode", set.beer_mode.to_owned())]
        .into_iter()
        .chain(set.stream_budget.map(|mb| ("streamBudget", mb.to_string())))
        .chain(set.card_budget.map(|mb| ("cardBudget", mb.to_string())))
        .map(|(key, value)| (key.to_owned(), value))
        .chain(set.settings.clone())
        .collect();
    let mut take = |keys: &[&str]| -> Vec<(String, String)> {
        let (taken, rest) = std::mem::take(&mut left).into_iter().partition(|(key, _)| keys.contains(&key.as_str()));
        left = rest;
        taken
    };
    const CITY: &[&str] = &["draw_scale", "crowd_density", "traffic_density"];
    let because = |yes: bool| if yes { Some(Standing::Estimate) } else { None };
    let fact = |part, is, state, decided, standing| Fact { part, is, state, decided, standing };
    let guessed = |known: bool| Some(if known { Standing::Estimate } else { Standing::Guess });
    let drive = match (place.cache_ssd, place.game_ssd) {
        (Some(false), _) => fact("drive", Some("Hard drive".into()), "cacheOnDisk", take(if by_drive { &["texture_detail"] } else { &[] }), because(by_drive)),
        (_, Some(false)) => fact("drive", Some("Hard drive".into()), "gameOnDisk", vec![], None),
        (Some(true), _) | (_, Some(true)) => fact("drive", Some("SSD".into()), "good", vec![], None),
        _ => fact("drive", None, "unknown", vec![], None),
    };
    let memory = fact(
        "memory",
        vram_gb.map(|gb| format!("{gb} GB")),
        if vram_gb.is_none() { "unknown" } else if by_others || crowded { "taken" } else if boxed < 8 { "small" } else { "good" },
        take(&["texture_detail", "texture_streaming_quality", "streamBudget", "cardBudget"]),
        Some(standing),
    );
    let chip = fact(
        "processor",
        processor.or_else(|| (hw.logical_cores > 0).then(|| format!("{} threads", hw.logical_cores))),
        if slow { "slow" } else if hw.logical_cores == 0 { "unknown" } else { "good" },
        take(if slow { CITY } else { &[] }),
        if slow { guessed(nvidia && listed.is_some()) } else { None },
    );
    let ram = fact(
        "ram",
        hw.ram_bytes.map(|b| format!("{} GB", b.div_ceil(1 << 30))),
        match hw.ram_bytes { None => "unknown", _ if short => "short", _ => "good" },
        take(if short { CITY } else { &[] }),
        because(short),
    );
    let screen = fact(
        "screen",
        hw.display_width.zip(hw.display_height).map(|(w, h)| match hw.refresh_hz {
            Some(hz) => format!("{w} × {h}, {hz} Hz"),
            None => format!("{w} × {h}"),
        }),
        if hw.display_width.is_none() { "unknown" } else { "good" },
        take(&["resolution", "frame_rate"]),
        Some(standing),
    );
    let scheduling = (own && !set.play_template && set.settings.contains_key("frame_generator")).then(|| {
        let on = hw.gpu_scheduling;
        fact(
            "scheduling",
            on.map(|on| if on { "On" } else { "Off" }.to_owned()),
            match on { Some(true) => "good", Some(false) => "off", None => "unknown" },
            take(&["frame_generator"]),
            // The tuned card was played with XeSS.
            Some(if tuned && on != Some(true) { standing } else { Standing::Estimate }),
        )
    });
    let battery = (hw.on_battery == Some(true)).then(|| fact("battery", Some("On battery".into()), "battery", vec![], None));
    let card = fact(
        "card",
        name.map(short_name),
        if standing == Standing::Guess { "unknown" } else { "good" },
        std::mem::take(&mut left),
        Some(standing),
    );
    let facts = [Some(card), Some(memory), Some(chip), Some(ram), Some(drive), Some(screen), scheduling, battery]
        .into_iter().flatten().collect();
    FitCheck {
        card: name.map(short_name),
        vram_gb,
        budget_gb,
        line_gb,
        held_back,
        ram_gb: hw.ram_bytes.map(|b| b.div_ceil(1 << 30)),
        cores: hw.logical_cores,
        standing,
        ray_tracing: match (family, name) {
            (Some(_), _) => Some(true),
            (None, Some(n)) if n.contains("GTX") || n.contains("UHD") => Some(false),
            _ => None,
        },
        others: hw.additional_adapters.iter().map(|a| short_name(&a.gpu)).collect(),
        free_gb: place.free_gb.map(|gb| gb as u64),
        facts,
        picks,
    }
}

/// The same play template as first setup, applied to the factory profile.
pub(crate) fn factory_profile(hw: &Hardware, config: &Config, place: Place) -> Option<crate::config::SettingsProfile> {
    let [_, pick, _] = check(hw, config, place).picks;
    if !pick.play_template {
        return None;
    }
    let mut launch = crate::config::LaunchOptions::default().with_local_from(&config.launch);
    launch.console = pick.console.into();
    launch.resolution = pick.resolution;
    launch.beer_mode = pick.beer_mode.into();
    launch.stream_budget = pick.stream_budget;
    launch.card_budget = pick.card_budget.or(config.launch.card_budget);
    let template: serde_json::Value = serde_json::from_str(PLAY_TEMPLATE).expect("embedded play template");
    let mut opts = serde_json::to_value(launch).expect("launch options");
    opts.as_object_mut().expect("launch options object").extend(
        template["launch"].as_object().expect("embedded launch options").clone(),
    );
    let launch = serde_json::from_value(opts).expect("embedded launch option types");
    Some(crate::config::SettingsProfile { launch, settings: pick.settings })
}

#[tauri::command]
pub(crate) async fn fit_check(config: Config) -> Reply<FitCheck> {
    tauri::async_runtime::spawn_blocking(move || {
        let hw = crate::hardware::detect();
        let paths = &config.paths;
        let place = Place {
            free_gb: crate::pcsetup::free_gb(&paths.data_dir),
            game_ssd: crate::platform::on_solid_state(&paths.game_dir),
            cache_ssd: crate::platform::on_solid_state(&paths.cache_dir),
        };
        check(&hw, &config, place)
    })
    .await
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pc(gpu: Option<&str>, vendor: Option<u32>, gb: f64, laptop: bool) -> Hardware {
        serde_json::from_value(serde_json::json!({
            "gpu": gpu, "arch": crate::hardware::architecture(gpu), "vendorId": vendor,
            "vramBytes": (gb * (1u64 << 30) as f64) as u64, "ramBytes": 16u64 << 30,
            "logicalCores": 12, "gpuLaptop": laptop.then_some(true), "os": "windows",
            "displayWidth": 1920, "displayHeight": 1080,
        }))
        .unwrap()
    }

    fn the_laptop() -> Hardware {
        pc(Some("NVIDIA GeForce RTX 4050 Laptop GPU"), Some(0x10de), 5.8, true)
    }

    fn assert_usable(fit: &FitCheck) {
        for pick in &fit.picks {
            assert!(crate::settings::rewrite("", &pick.settings).is_ok(), "{:?}", pick.settings);
            for (key, value) in &pick.settings {
                let def = crate::settings::SETTINGS.iter().find(|d| d.key == key).unwrap();
                assert!(def.choices.iter().any(|c| c.text == value), "{key} = {value}");
            }
        }
    }

    #[test]
    fn road_benchmark_profile_matrix() {
        use crate::config::SettingsProfile;
        use crate::profiles::{Action, edit};
        // Keep the historical comparator after the first-run recommendation changes.
        let row = Row::of(1, false, Pace::Same).detailed(6, Pace::Same, false, true);
        let pick = Pick {
            id: "recommended", settings: row.settings(Upscaler::Dlss), console: "series-s",
            resolution: "1920x1080".into(), beer_mode: "beer", stream_budget: Some(2560), card_budget: None, play_template: false,
            standing: Standing::Tuned, needs_gb: 0.0, verdict: "unknown",
        };
        let mut config = Config::default();
        config.launch.console = pick.console.into();
        config.launch.resolution = pick.resolution.clone();
        config.launch.beer_mode = pick.beer_mode.into();
        config.launch.stream_budget = pick.stream_budget;
        assert_eq!(pick.settings["frame_generation"],"2x");
        assert_eq!(pick.settings["upscaler_mode"],"balanced");
        assert_eq!(pick.beer_mode,"beer");
        assert_eq!(pick.stream_budget,Some(2560));
        let base = SettingsProfile {launch: config.launch.clone(), settings: pick.settings.clone()};
        let names = ["01 Reference 6 GB","02 Auto draw below 26 FPS","03 BEER Lite",
                     "05 Frame generation off","06 DLSS Performance",
                     "07 Old shadow processing","08 Early texture loading","09 GPU timing diagnostic"];
        config.active_profile = names[0].into();
        for (i,name) in names.iter().enumerate().skip(1) {
            let mut p = base.clone();
            match i {
                1 => p.launch.auto_draw = true,
                2 => p.launch.beer_mode = "lite".into(),
                3 => { p.settings.insert("frame_generation".into(),"off".into()); }
                4 => { p.settings.insert("upscaler_mode".into(),"performance".into()); }
                5 => p.launch.bench_computed_shadows = true,
                6 => p.launch.bench_early_textures = true,
                7 => p.launch.card_times = true,
                _ => unreachable!(),
            }
            let a = serde_json::to_value(&base.launch).unwrap();
            let b = serde_json::to_value(&p.launch).unwrap();
            let options = a.as_object().unwrap().iter().filter(|(k,v)| **v != b[k.as_str()]).count();
            let settings = p.settings.iter().filter(|(k,v)| base.settings.get(*k) != Some(*v)).count();
            assert_eq!(options+settings,1,"{name}");
            config.profiles.insert(name.to_string(),p);
        }
        let fresh = config.clone();
        let tmp=tempfile::tempdir().unwrap();
        let root=tmp.path();
        config.paths.data_dir=root.join("data");
        let ini=crate::settings::path(&config.paths.data_dir);
        std::fs::create_dir_all(ini.parent().unwrap()).unwrap();
        crate::settings::save(&config.paths.data_dir,&base.settings).unwrap();
        config.save(root).unwrap();
        for &name in names[1..].iter().chain([&names[0]]) {
            let expected = if name==names[0] {&base} else {&fresh.profiles[name]};
            let (selected,values)=edit(root,Config::load(root).unwrap(),Action::Select(name.into())).unwrap();
            assert_eq!(selected.active_profile,name);
            assert_eq!(selected.launch,expected.launch);
            assert_eq!(values,expected.settings,"{name}");
            assert_eq!(crate::settings::load(&selected.paths.data_dir).unwrap(),expected.settings);
        }
        let output=serde_json::json!({"config":fresh,"ini":std::fs::read_to_string(&ini).unwrap()});
        println!("PROFILE_FIXTURE {}",serde_json::to_string(&output).unwrap());
    }

    #[test]
    fn both_supported_memory_tiers_share_the_recorded_play_picture() {
        let source: serde_json::Value = serde_json::from_str(include_str!("../../src/graphics-template.json")).unwrap();
        let expected: Values = serde_json::from_value(source["settings"].clone()).unwrap();
        assert_eq!(expected.len(), 18);
        for key in ["lod_scale", "small_cull_threshold", "grass_lod", "tex_lod_scale_global", "bvh_quality"] {
            assert!(!expected.contains_key(key), "template must not hardcode {key} and downgrade Series S 1:1");
        }
        for (hw, is_eight) in [(the_laptop(), false), (whole_pc("RTX 4060", 8.0, false), true)] {
            let fit = check(&hw, &Config::default(), Place::default());
            let pick = &fit.picks[1];
            assert!(pick.play_template);
            assert_eq!((pick.console, pick.resolution.as_str(), pick.beer_mode, pick.card_budget),
                ("series-s", "1920x1080", "reblur", None));
            let mut picture = pick.settings.clone();
            assert_eq!(picture.remove("texture_streaming_quality").as_deref(), is_eight.then_some("low"));
            let mut tier_picture = expected.clone();
            if is_eight {
                tier_picture.insert("upscaler_mode".into(), "quality".into());
            }
            assert_eq!(picture, tier_picture);
            assert_eq!(pick.stream_budget, is_eight.then_some(LEAN_STREAM));
            assert_usable(&fit);
        }

        let mut constrained = Config::default();
        constrained.launch.card_budget = Some(3500);
        let fit = check(&the_laptop(), &constrained, Place::default());
        assert!(!fit.picks[1].play_template);
        assert_eq!(fit.picks[1].beer_mode, "standard");
        assert_eq!(fit.picks[1].settings["ray_reconstruction"], "off");
        assert_usable(&fit);
    }
    fn row(fit: &FitCheck) -> [&str; 5] {
        let s = &fit.picks[1].settings;
        ["upscaler_mode", "texture_detail", "draw_scale", "crowd_density", "frame_generation"].map(|k| s.get(k).map_or("default", String::as_str))
    }

    #[test]
    fn every_size_gets_its_row_of_the_design() {
        for (gb, name, wide, expected) in [
            (4.0, "RTX 3050 Laptop GPU", false, ["performance", "2 levels down", "50%", "50%", "off"]),
            (6.0, "RTX 3050 6GB Laptop GPU", false, ["quality", "full", "100%", "100%", "off"]),
            (6.0, "RTX 2060", false, ["quality", "full", "100%", "100%", "off"]),
            (6.0, "RTX 2060", true, ["quality", "full", "100%", "100%", "off"]),
            // As much memory as an RTX 4060 and two thirds of its speed.
            (8.0, "RTX 3050", false, ["quality", "full", "100%", "100%", "off"]),
            (8.0, "RTX 5050", false, ["quality", "full", "100%", "100%", "off"]),
            (8.0, "RTX 4060", false, ["quality", "full", "100%", "100%", "off"]),
            (8.0, "RTX 4060", true, ["quality", "full", "100%", "100%", "off"]),
            (8.0, "RTX 3070", false, ["quality", "full", "100%", "100%", "off"]),
            (12.0, "RTX 3060", false, ["balanced", "full", "50%", "75%", "2x"]),
            (12.0, "RTX 4070", false, ["quality", "full", "80%", "75%", "2x"]),
            (24.0, "RTX 4090", false, ["quality", "full", "100%", "100%", "2x"]),
            (24.0, "RTX 4090", true, ["quality", "full", "80%", "75%", "2x"]),
        ] {
            let mut hw = pc(Some(name), Some(0x10de), gb - 0.06, false);
            if wide {
                (hw.display_width, hw.display_height) = (Some(2560), Some(1440));
            }
            let fit = check(&hw, &Config::default(), Place::default());
            assert_eq!(row(&fit), expected, "{name} {wide}");
            assert_eq!(fit.standing, Standing::Estimate, "{name}");
            assert_eq!(fit.vram_gb, Some(gb as u64), "{name}");
            let output = if wide && gb > 8.0 { "2560x1440" } else { "1920x1080" };
            assert_eq!(fit.picks[1].resolution, output, "{name}");
            assert_usable(&fit);
        }
    }

    #[test]
    fn every_family_uses_its_own_upscaler() {
        for (name, vendor, upscaler) in [
            ("AMD Radeon RX 6700 XT", 0x1002, "fsr"),
            ("Intel(R) Arc(TM) A770 Graphics", 0x8086, "xess"),
        ] {
            let fit = check(&pc(Some(name), Some(vendor), 12.0, false), &Config::default(), Place::default());
            assert_eq!(fit.picks[1].settings["upscaler"], upscaler);
            assert_eq!(fit.picks[1].settings["frame_generator"], upscaler);
            assert!(!fit.picks[1].settings.contains_key("reflex"));
            assert_usable(&fit);
        }
    }

    #[test]
    fn unknown_old_and_double_cards_go_by_memory_alone_and_never_fail() {
        for (name, vendor, gb, mode) in [
            (None, None, 0.0, "performance"),
            (Some(""), None, 0.0, "performance"),
            (Some("NVIDIA GeForce GTX 1660"), Some(0x10de), 6.0, "balanced"),
            (Some("Intel(R) UHD Graphics 770"), Some(0x8086), 0.1, "performance"),
            (Some("card0 RTX 4090, card1 Arc A770"), None, 24.0, "balanced"),
            (Some("Some Card From 2028"), Some(0x10de), 16.0, "balanced"),
        ] {
            let fit = check(&pc(name, vendor, gb, false), &Config::default(), Place::default());
            assert_eq!(fit.standing, Standing::Guess, "{name:?}");
            assert!(factory_profile(&pc(name, vendor, gb, false), &Config::default(), Place::default()).is_none());
            assert_eq!(fit.picks[1].settings["upscaler"], "fsr");
            assert_eq!(fit.picks[1].settings["upscaler_mode"], mode, "{name:?}");
            assert_usable(&fit);
        }
    }

    #[test]
    fn a_slow_processor_or_little_memory_quiets_the_city_and_nothing_else() {
        let mut hw = pc(Some("RTX 4090"), Some(0x10de), 24.0, false);
        hw.logical_cores = 6;
        let fit = check(&hw, &Config::default(), Place::default());
        assert_eq!(row(&fit), ["quality", "full", "80%", "75%", "2x"]);
        assert_eq!(fit.held_back, Some("processor"));
        let mut hw = the_laptop();
        hw.ram_bytes = Some(8 << 30);
        let fit = check(&hw, &Config::default(), Place::default());
        assert_eq!(row(&fit), ["balanced", "2 levels down", "50%", "50%", "2x"]);
        assert_eq!((fit.held_back, fit.standing), (Some("memory"), Standing::Estimate));
    }

    fn there(hw: &Hardware) -> FitCheck {
        let fit = check(hw, &Config::default(), Place { free_gb: None, game_ssd: Some(true), cache_ssd: Some(true) });
        assert_usable(&fit);
        fit
    }

    fn whole_pc(gpu: &str, gb: f64, laptop: bool) -> Hardware {
        let mut hw = pc(Some(gpu), Some(0x10de), gb - 0.06, laptop);
        hw.cpu_name = Some("Intel(R) Core(TM) 7 250H".into());
        (hw.refresh_hz, hw.gpu_scheduling, hw.on_battery) = (Some(144), Some(true), Some(false));
        hw
    }

    #[test]
    fn gpu_scheduling_only_changes_the_picks_with_generated_frames() {
        let before = check(&the_laptop(), &Config::default(), Place::default());
        let fit = there(&whole_pc("NVIDIA GeForce RTX 4050 Laptop GPU", 5.86, true));
        assert_eq!(fit.standing, Standing::Tuned);
        for (now, was) in fit.picks.iter().zip(&before.picks) {
            let mut expected = was.settings.clone();
            if !was.play_template && expected.contains_key("frame_generator") { expected.insert("frame_generator".into(), "dlss".into()); }
            assert_eq!((&now.settings, &now.resolution, now.stream_budget), (&expected, &was.resolution, was.stream_budget));
        }
        assert!(!fit.facts.iter().any(|f| f.part == "scheduling"));
        assert_eq!(fit.picks[1].settings["frame_generator"], "xess");
    }

    #[test]
    fn every_setting_was_decided_by_exactly_one_part() {
        for hw in [whole_pc("RTX 4050 Laptop GPU", 6.0, true), whole_pc("RTX 4070", 12.0, false), whole_pc("RTX 4090", 24.0, false),
            pc(Some("AMD Radeon RX 6700 XT"), Some(0x1002), 12.0, false), pc(None, None, 0.0, false)] {
            for place in [Place::default(), Place { cache_ssd: Some(false), ..Place::default() }] {
                let fit = check(&hw, &Config::default(), place);
                let pick = &fit.picks[1];
                let mut all: Vec<_> = fit.facts.iter().flat_map(|f| f.decided.clone()).collect();
                all.sort();
                let mut expected: Vec<_> = pick.settings.clone().into_iter().collect();
                expected.extend([("resolution".to_owned(), pick.resolution.clone()), ("beerMode".to_owned(), pick.beer_mode.to_owned())]);
                expected.extend(pick.stream_budget.map(|mb| ("streamBudget".to_owned(), mb.to_string())));
                expected.extend(pick.card_budget.map(|mb| ("cardBudget".to_owned(), mb.to_string())));
                expected.sort();
                assert_eq!(all, expected, "{:?}", fit.card);
                assert!(fit.facts.iter().all(|f| f.decided.is_empty() || f.standing.is_some()), "{:?}", fit.facts);
            }
        }
    }

    #[test]
    fn a_read_that_fails_changes_nothing() {
        for (gpu, gb) in [("RTX 4060", 8.0), ("RTX 3060", 12.0), ("RTX 4090", 24.0)] {
            let mut bare = whole_pc(gpu, gb, false);
            (bare.cpu_name, bare.refresh_hz, bare.gpu_scheduling, bare.on_battery) = (None, None, None, None);
            let expected = check(&bare, &Config::default(), Place::default());
            assert_eq!(expected.picks[1].settings["frame_generator"], "xess", "{gpu}");
            let changes: [fn(&mut Hardware); 5] = [
                |hw| hw.cpu_name = Some("Intel(R) Core(TM) i7-13700H".into()),
                |hw| hw.refresh_hz = Some(165),
                |hw| hw.on_battery = Some(true),
                |hw| hw.gpu_scheduling = Some(false),
                // A little less than the whole card is what Windows always says.
                |hw| hw.vram_allowed_bytes = hw.vram_bytes.map(|b| (b as f64 * 0.88) as u64),
            ];
            for change in changes {
                let mut hw = bare.clone();
                change(&mut hw);
                assert_eq!(there(&hw).picks, expected.picks, "{gpu}");
            }
        }
    }

    #[test]
    fn the_chip_and_its_memory_pick_the_engines_detail() {
        let detail = |gpu: &str, gb: f64, pick: usize| {
            let mut set = there(&whole_pc(gpu, gb, false)).picks[pick].settings.clone();
            (set.remove("bvh_quality"), set.remove("water_simulation_quality"), set.remove("vehicle_hd_count"))
        };
        let own = |bvh: &str, water: &str, cars: &str| {
            let some = |s: &str| (!s.is_empty()).then(|| s.to_owned());
            (some(bvh), some(water), some(cars))
        };
        for (gpu, gb, expected) in [
            ("RTX 3050", 8.0, [own("", "low", ""), own("", "", ""), own("", "", "")]),
            ("RTX 3060", 12.0, [own("", "low", ""), own("", "medium", ""), own("", "", "")]),
            ("RTX 4060", 8.0, [own("", "medium", ""), own("", "", ""), own("", "", "")]),
            ("RTX 4070", 12.0, [own("", "", ""), own("high", "high", "2"), own("high", "high", "2")]),
            // Fast enough, and not enough memory.
            ("RTX 4070", 8.0, [own("", "", ""), own("", "", ""), own("", "", "")]),
            ("RTX 4090", 24.0, [own("", "", ""), own("high", "high", "2"), own("ultra", "high", "2")]),
        ] {
            for (pick, expected) in expected.iter().enumerate() {
                assert_eq!(&detail(gpu, gb, pick), expected, "{gpu} {gb} {pick}");
            }
        }
        let mut hw = whole_pc("RTX 4070", 12.0, false);
        hw.ram_bytes = Some(12 << 30);
        assert!(!there(&hw).picks[1].settings.contains_key("vehicle_hd_count"));
        // Other makers keep what they had.
        let amd = check(&pc(Some("AMD Radeon RX 7900 XTX"), Some(0x1002), 24.0, false), &Config::default(), Place::default());
        assert!(amd.picks.iter().all(|p| !p.settings.contains_key("bvh_quality")));
    }

    #[test]
    fn a_slower_chip_gives_up_more_and_a_faster_one_nothing() {
        let trims = |gpu: &str, gb: f64| {
            there(&whole_pc(gpu, gb, gpu.contains("Laptop"))).picks.map(|pick| {
                TRIMS[3].iter().filter(|(key, _)| pick.settings.contains_key(*key)).map(|(key, _)| (*key, pick.settings[*key].clone())).collect::<Vec<_>>()
            })
        };
        let step = |step: usize| {
            let mut list: Vec<_> = TRIMS[step].iter().map(|(k, v)| (*k, (*v).to_owned())).collect();
            list.sort_by_key(|(key, _)| TRIMS[3].iter().position(|(k, _)| k == key));
            list
        };
        let template_trim = [
            ("vrs_enabled", "off"), ("shadow_particle_shadows", "on"),
        ].into_iter().map(|(key, val)| (key, val.to_owned())).collect::<Vec<_>>();
        for (gpu, gb, expected) in [
            ("RTX 3050", 8.0, [step(3), template_trim.clone(), step(0)]),
            ("RTX 4050 Laptop GPU", 6.0, [step(3), template_trim.clone(), step(0)]),
            ("RTX 3060", 12.0, [step(3), step(2), step(0)]),
            ("RTX 4060", 8.0, [step(2), template_trim.clone(), step(0)]),
            ("RTX 4060 Ti", 8.0, [step(1), template_trim.clone(), vec![]]),
        ] {
            assert_eq!(trims(gpu, gb), expected, "{gpu}");
        }
        // Every step holds the one before it, and never asks for more.
        let rank = |value: &str| value.parse().unwrap_or_else(|_| ["low", "medium", "high"].iter().position(|v| *v == value).unwrap_or(0) as f32);
        for pair in TRIMS.windows(2) {
            for (key, value) in pair[0] {
                let lower = pair[1].iter().find(|(k, _)| k == key).unwrap().1;
                assert!(rank(lower) <= rank(value), "{key}");
            }
        }
        for (gpu, gb) in [("RTX 4070", 12.0), ("RTX 5070 Ti", 16.0), ("RTX 4090", 24.0)] {
            let set = &there(&whole_pc(gpu, gb, false)).picks[1].settings;
            assert!(!TRIMS[3].iter().any(|(key, value)| set.get(*key).is_some_and(|v| v == value)), "{gpu}");
        }
        // Four thirds of the pixels and more: a step down.
        let mut hw = whole_pc("RTX 4060 Ti", 16.0, false);
        (hw.display_width, hw.display_height) = (Some(2560), Some(1440));
        assert_eq!(there(&hw).picks[1].settings["directional_shadow_quality"], "low");
        // Other makers keep what they had.
        let amd = check(&pc(Some("AMD Radeon RX 6600"), Some(0x1002), 8.0, false), &Config::default(), Place::default());
        assert!(amd.picks.iter().all(|p| !p.settings.contains_key("vrs_enabled")));
    }

    #[test]
    fn beer_modes_choose_their_matching_reconstruction_path() {
        for (gpu, gb) in [("RTX 3050", 8.0), ("RTX 2060", 6.0), ("RTX 4060", 8.0), ("RTX 4070", 12.0), ("RTX 4090", 24.0)] {
            for pick in there(&whole_pc(gpu, gb, false)).picks {
                assert_ne!(pick.beer_mode, "standard", "{gpu}");
                assert_eq!(pick.settings["ray_reconstruction"], if pick.play_template { "off" } else { "on" }, "{gpu}");
            }
        }
    }

    #[test]
    fn nvidia_makes_its_own_frames_where_card_and_windows_allow_it() {
        let made = |gpu: &str, on: Option<bool>, hz| {
            let mut hw = whole_pc(gpu, 12.0, false);
            (hw.gpu_scheduling, hw.refresh_hz) = (on, Some(hz));
            let set = &there(&hw).picks[1].settings;
            (set["frame_generation"].clone(), set.get("frame_generator").cloned())
        };
        let by = |times: &str, by: Option<&str>| (times.to_owned(), by.map(str::to_owned));
        assert_eq!(made("RTX 4060", Some(true), 144), by("2x", Some("dlss")));
        assert_eq!(made("RTX 5070", Some(true), 60), by("2x", Some("dlss")));
        assert_eq!(made("RTX 4060", Some(false), 144), by("2x", Some("xess")));
        assert_eq!(made("RTX 4060", None, 144), by("2x", Some("xess")));
        assert_eq!(made("RTX 3070", Some(true), 144), by("2x", Some("xess")));
        assert_eq!(made("RTX 3050", Some(true), 144), by("2x", Some("xess")));
        assert_eq!(made("RTX 5090", Some(true), 60), by("2x", Some("dlss")));
        assert_eq!(made("RTX 5090", Some(true), 120), by("2x", Some("dlss")));
    }

    #[test]
    fn a_slow_processor_and_little_memory_are_one_step_and_not_two() {
        let mut hw = whole_pc("RTX 4070", 12.0, false);
        hw.cpu_name = Some("Intel(R) Core(TM) i7-9750H CPU @ 2.60GHz".into());
        let slow = there(&hw);
        assert_eq!(slow.held_back, Some("processor"));
        assert_eq!(slow.picks[1].settings["draw_scale"], "70%");
        hw.ram_bytes = Some(8 << 30);
        let both = there(&hw);
        assert_eq!((both.held_back, &both.picks), (Some("both"), &slow.picks));
    }

    #[test]
    fn a_hard_drive_and_other_programs_cost_textures() {
        let hw = whole_pc("RTX 4060", 8.0, false);
        let textures = |hw: &Hardware, place| check(hw, &Config::default(), place).picks[1].settings["texture_detail"].clone();
        assert_eq!(textures(&hw, Place::default()), "full");
        assert_eq!(textures(&hw, Place { cache_ssd: Some(false), ..Place::default() }), "1 level down");
        // The game alone on one is read once, and kept on the other drive.
        assert_eq!(textures(&hw, Place { game_ssd: Some(false), cache_ssd: Some(true), ..Place::default() }), "full");
        let mut busy = hw.clone();
        busy.vram_allowed_bytes = Some(5 << 30);
        let mut big = whole_pc("RTX 4090", 24.0, false);
        big.vram_allowed_bytes = Some(15 << 30);
        assert_eq!(textures(&big, Place::default()), "full");
        assert_eq!(textures(&busy, Place::default()), "full");
        assert!((check(&busy, &Config::default(), Place::default()).budget_gb - 5.0).abs() < 0.01);
        let mut laptop = whole_pc("RTX 4050 Laptop GPU", 6.0, true);
        laptop.vram_allowed_bytes = Some(3 << 30);
        assert_eq!(textures(&laptop, Place { cache_ssd: Some(false), ..Place::default() }), "2 levels down");
    }

    /// What this very PC reads and gets. Run by hand.
    #[test]
    #[ignore]
    fn this_pc() {
        let hw = crate::hardware::detect();
        println!("{} | {:?} | {:?} Hz | {:?} allowed | scheduling {:?} | battery {:?} | {:?} RAM", hw.gpu.as_deref().unwrap_or("?"),
            hw.cpu_name, hw.refresh_hz, hw.vram_allowed_bytes, hw.gpu_scheduling, hw.on_battery, hw.ram_bytes);
        let here = std::env::current_dir().ok().and_then(|dir| crate::platform::on_solid_state(&dir));
        let fit = check(&hw, &Config::default(), Place { free_gb: None, game_ssd: here, cache_ssd: here });
        for f in &fit.facts {
            println!("{} | {:?} | {} | {:?} | {:?}", f.part, f.is, f.state, f.standing, f.decided);
        }
    }

    #[test]
    fn the_line_is_the_engines_own() {
        // The measured run: a 5,240 MB budget and a 4,800 MB line.
        assert!((safe_gb(5240.0 / 1024.0) - 4803.0 / 1024.0).abs() < 0.01);
        assert_eq!([4.0, 4.6, 5.0].map(|n| verdict(n, 4.7)), ["fits", "tight", "over"]);
        assert_eq!(verdict(5.0, 0.0), "unknown");
    }

    #[test]
    fn a_small_screen_gets_a_size_it_can_show() {
        let mut hw = the_laptop();
        (hw.display_width, hw.display_height) = (Some(1366), Some(768));
        assert_eq!(check(&hw, &Config::default(), Place::default()).picks[1].resolution, "1280x720");
    }

    #[test]
    fn cards_are_named_as_people_name_them() {
        for (full, short) in [
            ("NVIDIA GeForce RTX 4050 Laptop GPU", "RTX 4050 Laptop"),
            ("AMD Radeon RX 7900 XTX", "RX 7900 XTX"),
            ("Intel(R) Arc(TM) A770 Graphics", "Arc A770"),
            ("Intel(R) UHD Graphics", "UHD"),
        ] {
            assert_eq!(short_name(full), short);
        }
    }
}
