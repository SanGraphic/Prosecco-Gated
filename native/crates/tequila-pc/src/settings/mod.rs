//! What the player set (`docs/PC_SYSTEM.md`, "Settings"): `settings.ini` beside the saves, and what comes of it.
//!
//! An option is one of three kinds. Most are the engine's: fields of its own settings, for which the console's version has no menu. They go into
//! every block of settings the engine is about to make current ([`applying`]), so that already the first one has them. Some are ours, and who hears
//! of those stands in [`tell`]. The rest are options of the program that ran this game before: there is nothing for them here yet. They stay in the
//! file as they are, and the log names those that would change something.
//!
//! The file is the player's: a key is only ever replaced in its line, when the player changes it here. An environment variable that says the same
//! wins over it.
mod capture;
mod controller;
mod file;
mod held;
mod late;
mod shape;

pub use controller::{bind_pad, keep_macro};
#[allow(unused_imports)]
pub(crate) use held::{begins_async, trees_mended};

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use larp_core::patience::Patience;
use larp_game::hooks::SettingsManager;
use larp_game::settings::{BLOCK_SIZE, Kind, Light, Ours, SETTINGS, ScreenEffect, Setting, Target, When, anothers_key, anothers_value, size, size_of, title_lists};

use crate::engine;

/// An option, and what the player wants of it.
struct Opt {
    def: &'static Setting,
    /// Which of its choices stands in the file; none: as the engine has it, or we.
    pick: Option<usize>,
    /// The choice given to this run, as in larp-hle's settings. A later apply must not see a pending restart choice.
    running: Option<usize>,
    /// What an environment variable says.
    env: Option<f64>,
    /// The engine's own value, as its first settings have it.
    own: Option<f64>,
}

impl Opt {
    fn value(&self) -> Option<f64> {
        self.env.or_else(|| self.running.map(|i| self.def.choices[i].value))
    }

    fn select(&mut self, pick: Option<usize>) -> bool {
        self.pick = pick;
        if matches!(when_of(self.def), When::Start(_)) {
            return false;
        }
        self.running = pick;
        true
    }

    /// A value as the file would have it.
    fn text(&self, v: f64) -> String {
        if self.def.target == Target::MipBias && v == larp_game::settings::MIP_ZERO {
            return "0".into();
        }
        match (self.def.choices.iter().find(|c| (c.value - v).abs() < 1e-4), self.def.target) {
            (Some(c), _) => c.text.into(),
            (None, Target::OutputSize { .. }) => {
                let (w, h) = size_of(v);
                format!("{w}x{h}")
            }
            _ => format!("{}", (v * 1000.0).round() / 1000.0),
        }
    }
}

/// Tequila's F10 special case: a frame reset does not rebuild all the lighting.
pub(crate) fn when_of(def: &Setting) -> When {
    match def.key {
        "global_illumination_quality" => When::Start("changing GI during play can cause moving lights"),
        key => held_until_start(key).map_or(def.when, When::Start),
    }
}

/// Why a change of a setting that counts at once otherwise waits for the next start in this run.
pub(crate) fn held_until_start(key: &str) -> Option<&'static str> {
    if key == "async_compute_enabled" { held::async_waits() } else { None }
}

struct State {
    path: PathBuf,
    /// Why nothing of what stands in the file counts.
    unread: Option<String>,
    /// What was turned off because the card was lost with it, and what to say of that.
    turned_off: Option<(&'static str, String)>,
    opts: Vec<Opt>,
    /// The size of the pictures the engine makes, once its first settings are current.
    output: Option<(u32, u32)>,
    /// What of the engine's own the player changed, and the engine has not heard of.
    changed: Vec<&'static str>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn state() -> MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---- The file and the environment ---------------------------------------------------------------------------------------------------------

/// The choice of `of` with this text, or with this number; `Some(None)`: `default`; none: it has no such choice.
fn choice(of: &Setting, text: &str) -> Option<Option<usize>> {
    if of.is_default_value(text) {
        return Some(None);
    }
    let by_text = of.choices.iter().position(|c| c.text.eq_ignore_ascii_case(text));
    let by_number = || text.parse::<f64>().ok().and_then(|n| of.choices.iter().position(|c| (c.value - n).abs() < 1e-4));
    by_text.or_else(by_number).map(Some)
}

/// A part of the whole: "75%", "0.75".
fn part(text: &str, from: f64, to: f64) -> Option<f64> {
    let part = match text.strip_suffix('%') {
        Some(percent) => percent.trim().parse::<f64>().ok()? / 100.0,
        None => text.parse().ok()?,
    };
    (from..=to).contains(&part).then_some(part)
}

/// What the text of an option's environment variable means.
fn meant(of: &Setting, text: &str) -> Option<f64> {
    let text = text.trim();
    let word = text.to_ascii_lowercase();
    match of.target {
        // larp-gpu's mip_bias::configured: the launcher can send offsets between menu steps.
        Target::MipBias => match word.as_str() {
            "" => None,
            "auto" | "auto-soft" | "stable" => of.choices.iter().find(|c| c.text == word).map(|c| c.value),
            _ => Some(match text.parse::<f32>() {
                Ok(0.0) => larp_game::settings::MIP_ZERO,
                Ok(n) if n.is_finite() => f64::from(n.clamp(-16.0, 16.0)),
                _ => 0.0,
            }),
        },
        // (Any rate, not only those of the menus.)
        Target::UpscalerScale => text.parse().ok().filter(|n| (0.33..=1.0).contains(n)),
        // (A percentage may stand there without its sign.)
        Target::PanelScale => match text.parse::<f64>() {
            Ok(percent) if (75.0..=200.0).contains(&percent) => Some(percent / 100.0),
            _ => part(text, 0.75, 2.0),
        },
        Target::PanelOpacity => part(text, 0.2, 1.0),
        Target::HdrPaperWhite => text.parse::<f64>().ok().filter(|n| n.is_finite()).map(|n| n.clamp(80.0, 500.0)),
        Target::Sharpening if word != "off" => text.parse().ok().filter(|v| (0.0..=1.0).contains(v)),
        // (Only its own words: `raw` names another mode, which is not here.)
        Target::BeerRr => match word.as_str() {
            "0" | "off" => Some(0.0),
            "beer" => Some(1.0),
            _ => None,
        },
        Target::Field { .. } => text.parse::<u32>().ok().filter(|n| (1..=1000).contains(n)).map(f64::from),
        Target::DrawScale => part(text, 0.2, 1.5),
        Target::CrowdDensity | Target::TrafficDensity => part(text, 0.0, 1.5),
        // (Darner's variables take any number of these.)
        Target::Ours(Ours::Adapter | Ours::MonitorOutput) => text.trim_start_matches('#').parse().ok().filter(|n| (1.0..=16.0).contains(n)),
        Target::Ours(Ours::AudioOutput) => match word.as_str() {
            "default" | "auto" | "0" => Some(0.0),
            _ => text.trim_start_matches('#').parse().ok().filter(|n| (1.0..=4.0).contains(n)),
        },
        Target::Ours(Ours::VramBudgetCap) => match word.as_str() {
            "auto" | "0" => Some(0.0),
            _ => text.parse::<f64>().ok().filter(|n| (2048.0..=32768.0).contains(n)),
        },
        Target::Ours(Ours::AnisoSamples) => match word.as_str() {
            "0" | "off" | "false" | "no" => Some(0.0),
            _ => word.trim_end_matches('x').parse::<u32>().ok().filter(|&n| matches!(n, 2 | 4 | 8 | 16)).map(f64::from),
        },
        Target::Ours(Ours::AnisoScope) => match word.as_str() {
            "smart" => Some(0.0),
            "repeating" => Some(1.0),
            "all" => Some(2.0),
            "off" | "0" => Some(3.0),
            _ => None,
        },
        Target::Ours(Ours::RawShadows) => match word.as_str() {
            "0" | "off" | "false" | "no" => Some(0.0),
            "sun" => Some(1.0),
            "both" | "1" | "on" | "true" | "yes" => Some(2.0),
            _ => None,
        },
        Target::Ours(Ours::CpuPlacement) => match word.as_str() {
            "auto" | "ccd" => Some(0.0),
            "split" => Some(1.0),
            "fast" => Some(2.0),
            "primary" => Some(3.0),
            "free" => Some(4.0),
            _ => None,
        },
        Target::Ours(Ours::GameLanguage) => {
            if matches!(word.as_str(), "auto" | "default" | "system") {
                Some(0.0)
            } else {
                of.choices.iter().find(|c| c.text.eq_ignore_ascii_case(text)).map(|c| c.value)
            }
        }
        Target::Ours(Ours::ControllerBackend) => match word.as_str() {
            "auto" => Some(0.0),
            "xinput" => Some(1.0),
            "dualsense" | "dualsense-hid" | "hid" => Some(2.0),
            "sdl" => Some(3.0),
            _ => None,
        },
        Target::Ours(Ours::SunShadowResolution) => match word.as_str() {
            "1280" => Some(1.0),
            "1536" => Some(0.0),
            "2048" => Some(2.0),
            "4096" => Some(3.0),
            _ => None,
        },
        Target::Ours(Ours::GiResolution) => match word.as_str() {
            "low" | "0" => Some(0.0),
            "medium" | "med" | "1" => Some(1.0),
            "high" | "2" => Some(2.0),
            "ultra" | "3" => Some(3.0),
            _ => None,
        },
        Target::Ours(Ours::GiUpdateRate) => match word.as_str() {
            "every frame" | "every_frame" | "full" | "100%" | "0" => Some(0.0),
            "reduced 50%" | "reduced_50" | "50%" | "half" | "1" => Some(1.0),
            "reduced 25%" | "reduced_25" | "25%" | "quarter" | "2" => Some(2.0),
            "fast" | "150%" | "3" => Some(3.0),
            _ => None,
        },
        Target::Ours(Ours::CloudShadows) => match word.as_str() {
            "512" | "low" => Some(512.0),
            "768" | "medium" | "med" => Some(768.0),
            "1536" | "high" => Some(1536.0),
            "2048" | "ultra" => Some(2048.0),
            _ => None,
        },
        Target::Ours(Ours::RtDenoiserQuality) => match word.as_str() {
            "low" | "fast" | "0" => Some(0.0),
            "medium" | "med" | "crisp" | "1" => Some(1.0),
            "high" | "stock" | "2" => Some(2.0),
            "off" | "raw" | "3" => Some(3.0),
            _ => None,
        },
        Target::Ours(Ours::GlassBlurRefraction) => match word.as_str() {
            "low" | "off" | "0" | "false" => Some(0.0),
            "high" | "on" | "1" | "2" | "true" => Some(2.0),
            _ => None,
        },
        Target::Ours(Ours::WakeDistance) => match word.as_str() {
            // Retail RAGE `0x5b83070` only handles `0..=5` for `+0x60c`; legacy `64m`/`-1` safely clamps to `128m` (`0.0`).
            "64m" | "64" | "-1" | "128m" | "128" | "0" => Some(0.0),
            "192m" | "192" | "1" => Some(1.0),
            "256m" | "256" | "2" => Some(2.0),
            "256m ultra" | "256m_ultra" | "ultra" | "3" => Some(3.0),
            _ => None,
        },
        Target::Ours(Ours::Pace) if text.parse::<u32>().is_ok() => text.parse().ok().filter(|n| (0.0..=64.0).contains(n)),
        Target::Ours(Ours::PreloadWorkers) if text.parse::<u32>().is_ok() => text.parse().ok().filter(|n| (0.0..=64.0).contains(n)),
        Target::Ours(Ours::PauseIdle) if text.parse::<u32>().is_ok() => text.parse().ok(),
        Target::Light(Light::Estimate | Light::Neutral | Light::Reflections | Light::Air | Light::Mirror) if text.parse::<f64>().is_ok() => {
            text.parse().ok().filter(|n| (0.0..=16.0).contains(n))
        }
        Target::Ours(Ours::SpeakerVolume) => part(text, 0.0, 8.0),
        Target::Ours(Ours::HdrBrightness) if text.parse::<f64>().is_ok_and(f64::is_finite) => text.parse().ok().map(|n: f64| n.clamp(0.25, 4.0)),
        // (The least the title is told of is 100.)
        Target::Ours(Ours::HdrPeak) if text.parse::<f64>().is_ok_and(f64::is_finite) => text.parse().ok().map(|n: f64| if n > 0.0 { n.clamp(100.0, 10_000.0) } else { 0.0 }),
        Target::Exposure if word != "off" => text.parse().ok().filter(|v| (-2.0..=2.0).contains(v)),
        Target::HudScale => part(text, 0.5, 1.5),
        // larp-gpu's framewarp::parse_reach_env, shared by the panel and renderer.
        Target::FrameWarpReach => text.parse::<f32>().ok().filter(|v| v.is_finite()).map(|v| f64::from(v.clamp(0.5, 15.0))),
        // Tequila's larp-hle::settings::env_value: these names are not boolean switches.
        Target::FrameGenerator | Target::Upscaler | Target::FrameGeneration | Target::Reflex => match (of.target, text) {
            (Target::FrameGeneration, "0") | (Target::Upscaler, "0") => Some(0.0),
            (Target::FrameGeneration, "1" | "2") => Some(1.0),
            (Target::FrameGeneration, "3") => Some(2.0),
            (Target::FrameGeneration, "4") => Some(3.0),
            (Target::FrameGenerator | Target::Upscaler, "1" | "2" | "3") => text.parse().ok(),
            _ => of.choices.iter().find(|c| c.text.eq_ignore_ascii_case(text)).map(|c| c.value),
        },
        // (A letter or its number, also of models the menu does not have; 0: the library's own choice.)
        Target::DlssPreset | Target::RrPreset => match (text.parse::<u32>(), word.as_bytes()) {
            // larp-gpu/src/dlss.rs::parse_preset accepts any u32 for SR. RR has its own range.
            (Ok(n), _) if of.target == Target::DlssPreset || n <= 15 => Some(f64::from(n)),
            (_, b"auto") if of.target == Target::RrPreset => Some(0.0),
            (_, [letter @ b'a'..=b'o']) => Some(f64::from(letter - b'a' + 1)),
            _ => None,
        },
        Target::DisplayMode => match word.as_str() {
            "windowed" | "window" | "0" => Some(0.0),
            "borderless" | "borderless-fullscreen" | "borderless_fullscreen" | "fullscreen" | "exclusive" | "1" => Some(1.0),
            _ => None,
        },
        _ => match (choice(of, text).flatten(), word.as_str()) {
            (Some(i), _) => Some(of.choices[i].value),
            (None, "off" | "false" | "no") => Some(0.0),
            (None, "on" | "true" | "yes") => Some(1.0),
            _ => None,
        },
    }
}

fn environment(of: &Setting) -> Option<f64> {
    let name = of.env?;
    let text = std::env::var(name).ok()?;
    let value = meant(of, &text);
    if value.is_none() {
        tracing::warn!("settings: {name}={text} is nothing {} can be; the file counts", of.key);
    }
    value
}

/// The options as `file` has them. Of a key that stands there twice the last value counts that is one.
fn options(path: &Path, file: &file::File) -> Vec<Opt> {
    let mut opts: Vec<_> = SETTINGS.iter().map(|def| Opt { def, pick: None, running: None, env: environment(def), own: None }).collect();
    for line in file.strays() {
        tracing::warn!("settings: {} line {line}: no `key = value`", path.display());
    }
    for e in file.entries() {
        let at = format!("{} line {}", path.display(), e.line);
        let Some(o) = opts.iter_mut().find(|o| o.def.key == e.key) else {
            if anothers_key(e.key) {
                tracing::debug!("settings: {at}: {} is another program's, and stays as it is", e.key);
            } else {
                tracing::warn!("settings: {at}: nobody knows `{}`", e.key);
            }
            continue;
        };
        if until_the_end(o.def) {
            if !e.value.eq_ignore_ascii_case("default") {
                tracing::info!("settings: {at}: {} is chosen in the menu for as long as the game runs, not in this file; it does not count", e.key);
            }
            continue;
        }
        // (As in Tequila: the size is given at the start, not in this file.)
        if o.def.at_launch() {
            if !e.value.eq_ignore_ascii_case("default") {
                let by = o.def.env.unwrap_or_default();
                tracing::warn!("settings: {at}: {} is given at the start ({by}), not in this file; it does not count", e.key);
            }
            continue;
        }
        match choice(o.def, e.value) {
            Some(pick) => o.pick = pick,
            // Wave V4.1 migration guard: legacy `wake_distance = 64m` (or `-1`) from V4 settings.ini safely clamps to `128m` (`0`).
            None if o.def.target == Target::Ours(Ours::WakeDistance)
                && matches!(e.value.trim().to_ascii_lowercase().as_str(), "64m" | "64" | "-1") =>
            {
                o.pick = Some(0);
                tracing::warn!("settings: {at}: wake_distance = {} is unsupported by retail RAGE (+0x60c >= 0); clamped safely to 128m", e.value);
            }
            // (`#` begins a comment here, so `adapter = #2` reads as nothing, too: the start reads that key by itself.)
            None if e.key == "adapter" && e.value.trim().is_empty() => o.pick = None,
            None if anothers_value(e.key, e.value) => {
                o.pick = None;
                tracing::info!("settings: {at}: {} = {} is another program's; here it is the default", e.key, e.value);
            }
            None => tracing::warn!("settings: {at}: {} is one of {}, not `{}`", e.key, file::values(o.def), e.value),
        }
    }
    for o in &mut opts {
        o.running = o.pick;
    }
    opts
}

/// Chosen for as long as the game runs, as in Tequila: the launcher's presets put the graphics back to what they are by themselves and do not know this
/// one, so in the file it would outlast them.
fn until_the_end(of: &Setting) -> bool {
    of.target == Target::RrPreset
}

/// How long somebody else may have the file for himself.
const PATIENCE: Duration = Duration::from_secs(3);

fn read(path: &Path) -> std::io::Result<Option<String>> {
    match Patience::of(PATIENCE).with(|| larp_core::text::read(path)) {
        Ok(text) if text.contains('\0') => Err(std::io::Error::other("it has bytes that are no text")),
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Puts `text` in the place of the file, which still has to say `before` (nothing: there is none). Either all of it is there afterwards or nothing
/// has changed.
fn write(path: &Path, before: Option<&str>, text: &str) -> std::io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let new = path.with_extension(format!("ini.{}.{}.new", std::process::id(), NEXT.fetch_add(1, Relaxed)));
    let mut file = std::fs::File::create_new(&new)?;
    let done = (|| {
        std::io::Write::write_all(&mut file, text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        Patience::of(PATIENCE).with(|| {
            if read(path)?.as_deref() != before {
                return Err(std::io::Error::other("somebody else changed it meanwhile"));
            }
            std::fs::rename(&new, path)
        })
    })();
    if done.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    done
}

/// Writes what is chosen for one option into the file. One after the other, and each what is chosen by then: of two changes in quick succession the last
/// one stands there.
fn keep_chosen(path: &Path, of: &'static Setting) -> Result<(), String> {
    if until_the_end(of) {
        return Ok(());
    }
    let _one = one_writes();
    let pick = state().as_ref().and_then(|s| s.opts.iter().find(|o| o.def.key == of.key)?.pick);
    let kept = keep(path, of, pick.map_or("default", |i| of.choices[i].text));
    kept.map_err(|e| format!("it counts until the game ends; it is not kept: {e}"))
}

/// Changes of the file go one after the other.
fn one_writes() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Writes a value for one option into the file, as it is by now.
fn keep(path: &Path, of: &Setting, value: &str) -> std::io::Result<()> {
    keep_line(path, of.key, value, file::section(of.page))
}

fn keep_line(path: &Path, key: &str, value: &str, section: &str) -> std::io::Result<()> {
    let before = read(path)?;
    let mut file = file::File::parse(&before.clone().unwrap_or_else(file::default_text));
    file.set(key, value, section);
    write(path, before.as_deref(), &file.text())
}

/// Reads the player's settings (a file with every option at its default is written if there is none) and tells everybody of ours. Once, before the
/// engine is changed.
pub fn load(path: PathBuf) {
    let mut unread = None;
    let text = match read(&path) {
        Ok(Some(text)) => text,
        Ok(None) => {
            let text = file::default_text();
            if let Err(e) = write(&path, None, &text) {
                tracing::warn!("settings: {} is not written: {e}", path.display());
            }
            text
        }
        Err(e) => {
            tracing::warn!("settings: {} is not read, everything is as if nothing were set: {e}", path.display());
            unread = Some(format!("settings.ini was not read, and nothing in it counts until the next start: {e}"));
            crate::panels::notice("settings.ini was not read", "Nothing in it counts until the next start. The log says why.");
            String::new()
        }
    };
    let file = file::File::parse(&text);
    tequila_input::pad_bindings::load(file.entries().map(|e| (e.key, e.value)));
    let mut opts = options(&path, &file);
    let turned_off = without_what_lost_the_card(&path, &mut opts);
    let set = opts.iter().filter(|o| o.value().is_some());
    let (later, now): (Vec<_>, Vec<_>) = set.partition(|o| idle(o.def));
    let [now, later] = [now, later].map(|some| some.into_iter().filter_map(|o| Some((o.def.key, o.text(o.value()?)))).collect::<Vec<_>>());
    crate::session::settings(&path, &now, &later, opts.len());
    opts.iter().for_each(tell);
    crate::render::generate::at_start();
    *state() = Some(State { path, unread, turned_off, opts, output: None, changed: Vec::new() });
}

/// The player's own folder: where the settings are, and beside them the saves. (Tequila has no other one: `LARP_DATA_DIR`, which its launcher names,
/// else a folder `data` beside the program, else `%LOCALAPPDATA%\larp\data`; `larp-core` finds it.)
pub(crate) fn home() -> Option<PathBuf> {
    state().as_ref().and_then(|s| Some(s.path.parent()?.to_owned()))
}

/// What the player should know of the file.
pub(crate) fn trouble() -> Option<String> {
    let guard = state();
    let s = guard.as_ref()?;
    s.unread.clone().or_else(|| s.turned_off.as_ref().map(|(_, said)| said.clone()))
}

/// Beside the settings: the option the card was lost with, for the next start.
fn loss(path: &Path) -> PathBuf {
    path.with_file_name("lost-with.txt")
}

/// The card's device is gone, or a library crashed, and this option, which is on, may be why: the next start turns it off. (The program ends now.)
pub(crate) fn off_after_loss(key: &str) {
    // (Whoever has the settings now may never give them back.)
    let Some(path) = STATE.try_lock().ok().and_then(|s| s.as_ref().map(|s| loss(&s.path))) else { return };
    match std::fs::write(&path, key) {
        Ok(()) => tracing::warn!("settings: the run ends with {key} on, which may be why: the next start turns it off"),
        Err(e) => tracing::warn!("settings: the run ends with {key} on, which the next start does not know: {e}"),
    }
}

/// Turns off what the last run lost the card with, in the file too: which, and what to say of it.
fn without_what_lost_the_card(path: &Path, opts: &mut [Opt]) -> Option<(&'static str, String)> {
    let key = std::fs::read_to_string(loss(path)).ok()?;
    if let Err(e) = std::fs::remove_file(loss(path)) {
        tracing::warn!("settings: {} stays: {e}", loss(path).display());
    }
    let o = opts.iter_mut().find(|o| o.def.key == key.trim() && o.value() != Some(0.0) && o.value().is_some())?;
    o.pick = choice(o.def, "off")?;
    o.running = o.pick;
    let said = format!("{} is off: with it on the graphics card stopped, or its library crashed, in the last run. You can turn it on again here.", o.def.label);
    tracing::warn!("settings: {said}");
    // (Seen as soon as there is a picture: nobody looks into the log for a row that went off by itself.)
    crate::panels::notice(format!("{} is off now", o.def.label), "The last run ended because of it. F10 has the switch.");
    if let Err(e) = keep(path, o.def, "off") {
        tracing::warn!("settings: {} = off is not kept: {e}", o.def.key);
    }
    Some((o.def.key, said))
}

// ---- What is ours -------------------------------------------------------------------------------------------------------------------------

/// Tells who has to know of an option that is not only a field of the engine's settings.
fn tell(o: &Opt) {
    let value = o.value();
    match o.def.target {
        // (The engine counts its time by the field; how long a frame really takes is the renderer's.)
        Target::Field { .. } if o.def.key == "frame_rate" => crate::render::frames::limit(value.map(|v| v.round() as u32)),
        Target::DisplayMode => crate::system::window::covers(value != Some(0.0)),
        Target::HudPlacement => crate::render::laid::set_radar_at_edge(value == Some(1.0)),
        Target::HudScale => crate::render::laid::set_radar_scale(value.unwrap_or(1.0) as f32),
        Target::Exposure => crate::render::laid::set_exposure(value.unwrap_or(0.0) as f32),
        Target::NeuralRendering => crate::render::neural::ask(value == Some(1.0)),
        Target::NeuralRenderingScale => crate::render::neural::ask_part(value.unwrap_or(1.0) as f32),
        Target::FrameGeneration => crate::render::generate::ask(value.unwrap_or(0.0) as u32),
        Target::FrameGenerator => crate::render::generate::ask_generator(value.map(|v| v as u32)),
        Target::TextureDetail => engine::leave_out_levels(value.unwrap_or(0.0) as u32),
        Target::FirstPerson => engine::first_person::set(value == Some(1.0)),
        Target::FirstPersonFov => engine::view_angle::set(value.map(|v| v as f32).filter(|&v| v > 0.0)),
        Target::CrowdDensity => engine::crowds::set_people(value.map(|v| v as f32)),
        Target::TrafficDensity => engine::crowds::set_cars(value.map(|v| v as f32)),
        Target::Hdr => crate::render::hdr::set(value == Some(1.0)),
        Target::HdrPaperWhite => crate::render::hdr::set_white(value.map(|v| v as f32)),
        Target::RainFix | Target::WeatherLook => tell_rain(o.def.target, value),
        Target::Reflex => crate::render::reflex::set(value),
        Target::FrameWarp => crate::render::warp::ask(value == Some(1.0)),
        Target::FrameWarpReach => crate::render::warp::ask_reach(value),
        Target::NvapiCvv => crate::render::cvv::ask(value == Some(1.0)),
        Target::ScreenEffect(effect) => engine::effects::keep(effect, value != Some(0.0)),
        Target::Darkening => engine::effects::darken(value.map(|v| v as f32)),
        Target::Light(of) => crate::render::light::set(of, value),
        Target::MipBias => crate::render::samplers::set_bias(value),
        Target::Upscaler => crate::render::upscaler::ask(value.map(|v| v as u32)),
        Target::UpscalerScale => crate::render::upscaler::ask_part(value),
        Target::DlssPreset => crate::render::dlss::ask_model(value.map(|v| v as u32)),
        Target::RrPreset => crate::render::rr::ask_model(value.map_or(0, |v| v as u32)),
        Target::Fsr4Int8 => crate::render::fsr::ask_own(value == Some(1.0)),
        Target::RayReconstruction => crate::render::rr::ask(value == Some(1.0)),
        Target::Sharpening => crate::render::sharpen::ask(value),
        Target::Sharpener => crate::render::sharpen::ask_kind(value.map_or(0, |v| v as u32)),
        Target::Ours(what) => tell_ours(what, value),
        of @ (Target::PanelScale | Target::PanelOpacity | Target::PerfAlerts) => crate::panels::tequila::settings_are(of, value),
        Target::BeerRr => crate::render::raw::ask(value == Some(1.0)),
        // Fields of the engine's settings go to it with them ([`applying`], [`changing`]); so does how far things are drawn. The figures have one side.
        Target::Field { .. } | Target::OutputSize { .. } | Target::DrawScale | Target::PanelSide => {}
    }
}

/// Rain that falls: by the row `weather`, else by `rain_fix`, else as the launcher says, which has it on unless `LARP_RAIN_FIX` is off, as Tequila
/// does. (Every weather in turn is a change of the engine's code: `engine::weathers`.)
fn tell_rain(of: Target, value: Option<f64>) {
    static SAID: Mutex<[Option<f64>; 2]> = Mutex::new([None; 2]);
    let [weather, rain] = {
        let mut said = SAID.lock().unwrap_or_else(PoisonError::into_inner);
        said[usize::from(of == Target::RainFix)] = value;
        *said
    };
    let usual = || !std::env::var("LARP_RAIN_FIX").is_ok_and(|v| ["0", "off", "false"].contains(&v.trim().to_ascii_lowercase().as_str()));
    engine::rain::set(Some(weather.is_some_and(|v| v > 0.0) || rain.map_or_else(usual, |v| v != 0.0)));
}

/// (What is only asked for, [`wanted`], needs no word: the threads' and the pictures' folder.)
fn tell_ours(what: Ours, value: Option<f64>) {
    match what {
        Ours::Adapter => crate::render::choose_card(value.map(|v| v as usize)),
        Ours::Pace => crate::render::refresh::set_pace(value.unwrap_or(0.0) as i32),
        Ours::DarkTitle => crate::system::comfort::dark_title(value.filter(|&v| v < 2.0).map(|v| v != 0.0)),
        Ours::KeepAwake => crate::system::comfort::keep_awake(value != Some(0.0)),
        Ours::PauseIdle => crate::render::idle::set(Duration::from_secs(value.unwrap_or(0.0) as u64)),
        Ours::RecordSide => crate::system::hold_render_threads(value != Some(0.0)),
        Ours::SkipIntro => crate::system::skip_films(value.unwrap_or(0.0) as u8),
        Ours::SkipStart => tequila_input::answer_start_screen(value == Some(1.0)),
        Ours::SpeakerVolume => tequila_sound::set_echo(value.unwrap_or(1.0) as f32),
        Ours::PreloadWorkers => crate::render::set_compile_threads(value.unwrap_or(0.0) as u32),
        Ours::Stretch => crate::render::canvas::set_stretch(value == Some(1.0)),
        Ours::PauseBars => crate::render::canvas::set_pause_bars(value != Some(0.0)),
        Ours::CutsceneBars => {
            // (Before the engine is there its code is not known yet: `install` asks again.)
            crate::engine::cutscene_bars::show(value != Some(0.0));
        }
        Ours::HdrBrightness => crate::render::hdr::set_brightness(value.unwrap_or(1.0) as f32),
        Ours::HdrPeak => crate::render::hdr::set_peak(value.unwrap_or(0.0) as f32),
        Ours::ConsolePreset => {
            if let Some(v) = value {
                let name = match v.round() as u32 {
                    1 => "series-x",
                    2 => "ps5-pro",
                    _ => "series-s",
                };
                tracing::info!(console_preset = name, "settings: console baseline preference recorded");
            }
        }
        Ours::WindowModeEx => {
            if let Some(v) = value {
                crate::system::window::set_window_mode_ex(v.round() as u32);
            }
        }
        Ours::MonitorOutput => {
            if let Some(v) = value {
                crate::system::window::set_monitor(v.round() as u32);
            }
        }
        Ours::AnisoSamples => crate::render::samplers::set_aniso(value.map(|v| v.round() as u32)),
        Ours::AnisoScope => crate::render::samplers::set_aniso_scope(value.map(|v| v.round() as u32)),
        Ours::RawShadows => crate::render::raw_shadows::set_mode(value.map(|v| v.round() as u32)),
        Ours::VramBudgetCap => crate::render::card::set_vram_budget_cap_mb(value.map(|v| v.round() as u64)),
        Ours::StreamPoolBudget => crate::system::set_stream_pool_budget_mb(value.map(|v| v.round() as u64)),
        Ours::CpuPlacement => crate::engine::placement::set_cpu_placement_mode(value.map(|v| v.round() as u32)),
        Ours::KeepPipelinesInRam => crate::render::start::set_keep_pipelines_in_ram(value.map(|v| v.round() as u32)),
        Ours::AsyncPipelineCompile => crate::render::start::set_async_pipeline_compile(value.map(|v| v != 0.0)),
        Ours::FgProxy => crate::render::generate::set_fg_proxy(value.unwrap_or(0.0) as u32),
        Ours::GameLanguage => {
            let lang = value.and_then(|v| {
                const LANGS: &[&str] = &[
                    "auto", "en-US", "es-ES", "fr-FR", "de-DE", "it-IT", "pt-BR",
                    "ru-RU", "pl-PL", "ja-JP", "ko-KR", "zh-CN", "zh-TW",
                ];
                LANGS.get(v.round() as usize).copied()
            });
            crate::system::set_game_language(lang);
        }
        Ours::SkippedDrawLogging => crate::render::recorder::set_skipped_draw_logging(value == Some(1.0)),
        Ours::CrashDumpCapture => crate::system::set_crash_dump_capture(value != Some(0.0)),
        Ours::ShaderCacheAction => {
            if let Some(dir) = home() {
                let sentinel = dir.join("shader_cache_action.txt");
                match value.map(|v| v.round() as u32) {
                    Some(1) => {
                        let _ = std::fs::write(&sentinel, "clear\n");
                        tracing::info!("settings: scheduled shader cache clear on next restart");
                    }
                    Some(2) => {
                        let _ = std::fs::write(&sentinel, "rebuild\n");
                        tracing::info!("settings: scheduled shader cache rebuild on next restart");
                    }
                    _ => {
                        let _ = std::fs::remove_file(&sentinel);
                    }
                }
            }
        }
        Ours::HudOverlay => {
            if let Some(v) = value {
                use tequila_overlay::overlay::perf::{self, Size};
                let size = match v.round() as u32 {
                    1 => Size::Simple,
                    2 => Size::Full,
                    _ => Size::Off,
                };
                perf::set_size(size);
            }
        }
        Ours::HudFrameGraph => tequila_overlay::overlay::perf::set_section(tequila_overlay::overlay::perf::HUD_SEC_GRAPH, value != Some(0.0)),
        Ours::HudCpuBars => tequila_overlay::overlay::perf::set_section(tequila_overlay::overlay::perf::HUD_SEC_CPU, value != Some(0.0)),
        Ours::HudVramPools => tequila_overlay::overlay::perf::set_section(tequila_overlay::overlay::perf::HUD_SEC_VRAM, value != Some(0.0)),
        Ours::HudStorageStats => tequila_overlay::overlay::perf::set_section(tequila_overlay::overlay::perf::HUD_SEC_STORAGE, value != Some(0.0)),
        Ours::HudPipelineStats => tequila_overlay::overlay::perf::set_section(tequila_overlay::overlay::perf::HUD_SEC_PIPELINES, value != Some(0.0)),
        Ours::AudioOutput => tequila_sound::set_output_device(value.unwrap_or(0.0) as u32),
        Ours::ControllerBackend => tequila_input::set_controller_backend(value.unwrap_or(0.0) as u32),
        Ours::RawMouseInput => tequila_input::set_raw_mouse(value != Some(0.0)),
        Ours::GiResolution => engine::subpass::set_gi_resolution(value.map(|v| v.round() as u32)),
        Ours::GiUpdateRate => engine::ultra::set_f10_gi_update_rate(value.map(|v| v.round() as u32)),
        Ours::CloudShadows => engine::subpass::set_cloud_shadows(value.map(|v| v.round() as u32)),
        Ours::FullResReflections => engine::subpass::set_full_res_reflections(value.map(|v| v != 0.0)),
        Ours::HighlightsInReflections => engine::subpass::set_highlights_in_reflections(value.map(|v| v != 0.0)),
        Ours::RtDenoiserQuality => engine::ultra::set_f10_rt_denoiser(value.map(|v| v.round() as u32)),
        Ours::SunShadowResolution
        | Ours::GlassBlurRefraction
        | Ours::WakeDistance
        | Ours::ScreenshotFolder
        | Ours::AspectRatio
        | Ours::Supersampling
        | Ours::OutputResolution
        | Ours::Vsync
        | Ours::ImportProfile => {}
    }
}

/// Which folder pictures of the screen go to, as the file names it: `tequila`, `pictures` or `captures`. (`LARP_SCREENSHOT_DIR` comes before it, and may
/// name any folder.)
pub fn screenshot_folder() -> &'static str {
    match wanted(Target::Ours(Ours::ScreenshotFolder)) {
        Some(1.0) => "pictures",
        Some(2.0) => "captures",
        _ => "tequila",
    }
}

/// What the player chose for an option, if he did.
fn value_of(key: &str) -> Option<f64> {
    state().as_ref()?.opts.iter().find(|o| o.def.key == key)?.value()
}

pub(crate) fn wanted(target: Target) -> Option<f64> {
    state().as_ref()?.opts.iter().find(|o| o.def.target == target)?.value()
}

/// Whether one of the engine's effects of the screen stays.
pub fn screen_effect_kept(effect: ScreenEffect) -> bool {
    wanted(Target::ScreenEffect(effect)) != Some(0.0)
}

/// The size of the picture the engine is to make, if the player chose one.
pub fn output() -> Option<(u32, u32)> {
    Some(chosen(&state().as_ref()?.opts)?.0.output)
}

/// What `resolution` comes to with `aspect_ratio` and `supersampling`, and what of it cannot be.
fn chosen(opts: &[Opt]) -> Option<(shape::Shape, Option<String>)> {
    // (A size the engine lists gives way to the one in `uw-options.ini`: `LARP_ULTRAWIDE=1`.)
    let given = opts
        .iter()
        .find(|o| o.def.at_launch())?
        .value()
        .or_else(|| opts.iter().find(|o| o.def.target == Target::Ours(Ours::OutputResolution)).and_then(Opt::value));
    if let Some(output) = engine::wide::asked().filter(|_| given.is_none_or(|v| title_lists(size_of(v).0, size_of(v).1))) {
        return Some((shape::Shape { output, smaller: None }, None));
    }
    let given = given?;
    let ours = |what| opts.iter().find(|o| o.def.target == Target::Ours(what)).and_then(Opt::value).unwrap_or(0.0);
    let small = std::env::var("LARP_CONSOLE").is_ok_and(|which| which.trim().eq_ignore_ascii_case("series-s"));
    Some(shape::shape(size_of(given), ours(Ours::AspectRatio) as usize, ours(Ours::Supersampling), small))
}

/// An environment variable says that the engine's own upscaler stays, so no other can be chosen while the game runs either.
pub fn upscaler_kept() -> bool {
    state().as_ref().and_then(|s| s.opts.iter().find(|o| o.def.target == Target::Upscaler)?.env) == Some(0.0)
}

/// Whether the figures of how the game runs are on the left side, and how large they are.
pub(crate) fn panel_left() -> bool {
    wanted(Target::PanelSide) != Some(1.0)
}

pub(crate) fn panel_scale() -> f32 {
    wanted(Target::PanelScale).map_or(1.0, |v| v.clamp(0.75, 2.0) as f32)
}

/// How dense their background is.
pub(crate) fn panel_opacity() -> f32 {
    wanted(Target::PanelOpacity).map_or(0.8, |v| v.clamp(0.2, 1.0) as f32)
}

/// An option as a menu shows it.
pub(crate) struct Shown {
    pub(crate) def: &'static Setting,
    /// What it is if nothing is chosen, if that is known.
    pub(crate) usual: String,
    pub(crate) pick: Option<usize>,
    pub(crate) running: Option<usize>,
    /// An environment variable says it: the value, and which.
    pub(crate) fixed: Option<(String, &'static str)>,
}

/// All options that do something here and can be chosen while the game runs.
pub(crate) fn shown() -> Vec<Shown> {
    let guard = state();
    let output = guard.as_ref().and_then(|s| s.output);
    let there = |o: &&Opt| !(o.def.ini_only() || idle(o.def) || output.is_some_and(|size| in_vain(o.def.target, size)));
    let all = guard.iter().flat_map(|s| &s.opts).filter(there).map(|o| Shown {
        def: o.def,
        usual: o.def.target.layer_default().map(str::to_owned).or_else(|| o.own.map(|v| o.text(v))).unwrap_or_default(),
        pick: o.pick,
        running: o.running,
        fixed: o.env.map(|v| (o.text(v), o.def.env.unwrap_or_default())),
    });
    all.collect()
}

/// Output dimensions for the current run (`[1920, 1080]` before the first apply).
pub(crate) fn current_output_size() -> [u32; 2] {
    let guard = state();
    if let Some(s) = guard.as_ref() {
        if let Some((w, h)) = s.output {
            return [w, h];
        }
        if let Some((shape, _)) = chosen(&s.opts) {
            return [shape.output.0, shape.output.1];
        }
    }
    [1920, 1080]
}

/// Currently running (active in VRAM) value string for `key`, or `None` when at Series S / title default.
pub(crate) fn running_value(key: &str) -> Option<String> {
    let guard = state();
    let s = guard.as_ref()?;
    let o = s.opts.iter().find(|o| o.def.key == key)?;
    o.value().map(|v| o.text(v))
}

/// It changes nothing in a picture of this size.
fn in_vain(target: Target, (width, height): (u32, u32)) -> bool {
    match target {
        // (The interface is as wide as such a picture.)
        Target::HudPlacement => u64::from(width) * 9 <= u64::from(height) * 16,
        // (It has no picture of its own then: [`interface`].)
        Target::HudScale => (width, height) == (3840, 2160) && !engine::budget::apart(),
        _ => false,
    }
}

/// This program has nothing for it to change (yet).
fn idle(of: &Setting) -> bool {
    // (The figures are always on the left, as Tequila has them. And what has one choice is no choice.)
    matches!(of.target, Target::PanelSide) || of.choices.len() < 2
}

/// The player chooses for an option: one of its choices, or none. It counts at once where that is possible; the file keeps it. An error says why it
/// does not, or that it only counts until the game ends.
pub(crate) fn choose(key: &str, pick: Option<usize>) -> Result<(), String> {
    if key == "settings_profile_action"
        && let Some(action @ (1 | 2)) = pick
    {
        return apply_profile_action(action);
    }
    let (path, def) = take(key, pick)?;
    keep_chosen(&path, def)
}

/// Applies a one-shot profile action from F10 Advanced Options (`1` = 6GB Series S 1:1 safe baseline,
/// `2` = reset all graphics overrides to `default`) and resets the action selector back to `"default"`.
fn apply_profile_action(action: usize) -> Result<(), String> {
    let path = state().as_ref().ok_or("there are no settings")?.path.clone();
    let preset: &[(&str, &str)] = match action {
        1 => &[
            ("upscaler", "dlss"),
            ("upscaler_mode", "quality"),
            ("frame_rate", "30"),
            ("texture_detail", "full"),
            ("vram_budget_cap", "auto"),
            ("anisotropic_filtering", "16x"),
            ("anisotropic_scope", "smart"),
            ("keep_pipelines_in_memory", "auto"),
        ],
        2 => &[
            ("global_illumination_quality", "default"),
            ("reflection_quality", "default"),
            ("directional_shadow_quality", "default"),
            ("local_shadow_quality", "default"),
            ("volumetrics_quality", "default"),
            ("water_quality", "default"),
            ("ambient_lighting_quality", "default"),
            ("hair_quality", "default"),
            ("particle_lighting_quality", "default"),
            ("scattering_volume_quality", "default"),
            ("volumetrics_raymarch_quality", "default"),
            ("terrain_quality", "default"),
            ("terrain_shadow_quality", "default"),
            ("water_reflection_quality", "default"),
            ("water_refraction_quality", "default"),
            ("vram_budget_cap", "default"),
            ("stream_pool_budget", "default"),
            ("sun_shadow_resolution", "default"),
            ("bounced_light_detail", "default"),
            ("gi_update_rate", "default"),
            ("cloud_shadows", "default"),
            ("full_res_reflections", "default"),
            ("highlights_in_reflections", "default"),
            ("rt_denoiser_quality", "default"),
            ("glass_blur_refraction", "default"),
            ("wake_distance", "default"),
        ],
        _ => &[],
    };
    for &(k, v) in preset {
        if let Ok(p) = named(k, v) {
            let _ = take(k, p);
            if let Some(def) = SETTINGS.iter().find(|s| s.key == k) {
                let _ = keep_chosen(&path, def);
            }
        }
    }
    let _ = take("settings_profile_action", None);
    if let Some(def) = SETTINGS.iter().find(|s| s.key == "settings_profile_action") {
        let _ = keep_chosen(&path, def);
    }
    tracing::info!(action, "settings: applied F10 Advanced Options profile action");
    Ok(())
}

/// An option gets another of its choices until the game ends. (While the player goes through them.)
pub(crate) fn try_pick(key: &str, pick: Option<usize>) -> Result<(), String> {
    take(key, pick).map(|_| ())
}

/// An option gets another value until the game ends, as the file would name it. (For scenes.)
pub(crate) fn try_out(key: &str, value: &str) -> Result<(), String> {
    take(key, named(key, value)?).map(|_| ())
}

/// The choice of an option that the file would name so (none: its default).
pub(crate) fn named(key: &str, value: &str) -> Result<Option<usize>, String> {
    let pick = SETTINGS.iter().find(|def| def.key == key).and_then(|def| choice(def, value));
    pick.ok_or_else(|| format!("no setting is {key} = {value}"))
}

/// The choice counts, as far as that is possible at once. The file, and the option it is.
fn take(key: &str, pick: Option<usize>) -> Result<(PathBuf, &'static Setting), String> {
    let mut guard = state();
    let s = guard.as_mut().ok_or("there are no settings")?;
    let o = s.opts.iter_mut().find(|o| o.def.key == key).ok_or("nobody knows it")?;
    if let Some(by) = o.def.env.filter(|_| o.env.is_some()) {
        return Err(format!("{by} in the environment says it"));
    }
    if pick.is_some_and(|i| i >= o.def.choices.len()) {
        return Err("it has no such choice".into());
    }
    let def = o.def;
    s.turned_off.take_if(|(of, _)| *of == key);
    tracing::info!("settings: {key} = {}", pick.map_or("default", |i| def.choices[i].text));
    if !o.select(pick) {
        return Ok((s.path.clone(), def));
    }
    tell(o);
    if def.target == Target::Ours(Ours::Vsync) {
        s.changed.push("sync_interval");
        CHANGED.store(true, Release);
    } else if def.target == Target::Ours(Ours::SunShadowResolution) {
        s.changed.push("directional_shadow_quality");
        CHANGED.store(true, Release);
    } else if def.target == Target::Ours(Ours::GlassBlurRefraction) {
        s.changed.push("alpha_transmission");
        CHANGED.store(true, Release);
    } else if def.target == Target::Ours(Ours::WakeDistance) {
        s.changed.push("water_tessellation_quality");
        CHANGED.store(true, Release);
    } else if def.target.in_block() || def.target == Target::Upscaler {
        s.changed.push(def.key);
        CHANGED.store(true, Release);
    }
    Ok((s.path.clone(), def))
}

/// The player looks through the eyes of the person played, or does not any more; the file keeps it.
pub fn change_first_person() {
    let on = !engine::first_person::on();
    engine::first_person::set(on);
    crate::panels::brief(if on { "First person" } else { "Third person" });
    let path = state().as_mut().and_then(|s| {
        let o = s.opts.iter_mut().find(|o| o.def.target == Target::FirstPerson)?;
        o.select(choice(o.def, if on { "on" } else { "off" }).flatten());
        Some((s.path.clone(), o.def))
    });
    let Some((path, def)) = path else { return };
    // (Whoever presses the key is the thread the game runs on, and a disk may take its time.)
    let written = move || match keep_chosen(&path, def) {
        Ok(()) => tracing::info!("settings: {} = {}", def.key, if on { "on" } else { "off" }),
        Err(why) => tracing::warn!("settings: {} = {}: {why}", def.key, if on { "on" } else { "off" }),
    };
    if let Err(e) = std::thread::Builder::new().name("pc-settings".into()).spawn(written) {
        tracing::warn!("settings: what was changed is not kept: {e}");
    }
}

// ---- The engine's own ---------------------------------------------------------------------------------------------------------------------

/// A block of the engine's settings.
#[derive(Clone, Copy)]
struct Block(*mut u8);

impl Block {
    /// # Safety
    /// It is a block of the engine's, which nobody else is at, and has a field of `kind` at `at`.
    unsafe fn get(self, at: usize, kind: Kind) -> f64 {
        // SAFETY: by contract.
        unsafe {
            let at = self.0.add(at);
            match kind {
                Kind::Bool => f64::from(at.read()),
                Kind::U32 => f64::from(at.cast::<u32>().read_unaligned()),
                Kind::I32 => f64::from(at.cast::<i32>().read_unaligned()),
                Kind::F32 => f64::from(at.cast::<f32>().read_unaligned()),
            }
        }
    }

    /// # Safety
    /// As for [`Self::get`].
    unsafe fn put(self, at: usize, kind: Kind, v: f64) {
        // SAFETY: by contract.
        unsafe {
            let at = self.0.add(at);
            match kind {
                Kind::Bool => at.write((v != 0.0).into()),
                Kind::U32 => at.cast::<u32>().write_unaligned(v as u32),
                Kind::I32 => at.cast::<i32>().write_unaligned(v as i32),
                Kind::F32 => at.cast::<f32>().write_unaligned(v as f32),
            }
        }
    }

    /// The value of an option; none: it is not one of the engine's.
    ///
    /// # Safety
    /// As for [`Self::get`]: the fields are those of the table.
    unsafe fn has(self, target: Target) -> Option<f64> {
        // SAFETY: by contract.
        unsafe {
            match target {
                Target::Field { at, kind } => Some(self.get(at, kind)),
                Target::OutputSize { width_at, height_at } => Some(size(self.get(width_at, Kind::U32) as u32, self.get(height_at, Kind::U32) as u32)),
                _ => None,
            }
        }
    }

    /// # Safety
    /// As for [`Self::has`].
    unsafe fn takes(self, target: Target, v: f64) {
        // SAFETY: by contract.
        unsafe {
            match target {
                Target::Field { at, kind } => self.put(at, kind, v),
                Target::OutputSize { width_at, height_at } => {
                    let (w, h) = size_of(v);
                    self.put(width_at, Kind::U32, w.into());
                    self.put(height_at, Kind::U32, h.into());
                }
                _ => {}
            }
        }
    }
}

/// What the engine gets for a field: what Max Ray Tracing holds it at, else what is chosen, unless that breaks the picture. None: its own.
fn counts(key: &'static str, chosen: Option<f64>, own: f64) -> Option<f64> {
    crate::render::beer_perf::holds(key).or_else(|| crate::render::raw::holds(key)).or_else(|| held::held(key, chosen, Some(own)))
}

/// What the option for how far things are drawn makes of the engine's own value of a field; none: it does not concern this one.
fn at_distance(key: &str, own: f64, scale: f64) -> Option<f64> {
    Some(match key {
        // (All as it is: nothing of it is ours then.)
        _ if (scale - 1.0).abs() <= 1e-4 => return None,
        "lod_scale" if own > 0.0 => (own * scale).clamp(0.15, 4.0),
        "grass_lod" if own > 0.0 => (own * scale).clamp(0.1, 4.0),
        // (From which size on something is left out: it goes the other way, and only things closer than usual are.)
        "small_cull_threshold" if scale < 1.0 && own > 0.0 => (own / scale).min(4.0),
        "small_cull_threshold" if scale < 1.0 => ((1.0 - scale) * 2.5).clamp(0.0, 4.0),
        _ => return None,
    })
}

/// The engine keeps the distance of its objects' detail a second time, where these settings do not reach ([`engine::draw_distance`]).
fn tell_distance(opts: &[Opt], scale: Option<f64>) {
    let o = opts.iter().find(|o| o.def.key == "lod_scale");
    engine::draw_distance::set(o.and_then(|o| o.value().or_else(|| at_distance(o.def.key, o.own?, scale?))));
}

/// The engine is about to make these settings current: the player's go in. What there is to say, the first time.
///
/// # Safety
/// `block` is a block of the engine's settings, and nobody else is at it.
unsafe fn applying(s: &mut State, block: Block) -> Option<String> {
    let first = s.output.is_none();
    let scale = s.opts.iter().find(|o| o.def.target == Target::DrawScale).and_then(Opt::value);
    let vsync_override = s.opts.iter().find(|o| o.def.target == Target::Ours(Ours::Vsync)).and_then(Opt::value);
    let sun_res_override = s.opts.iter().find(|o| o.def.target == Target::Ours(Ours::SunShadowResolution)).and_then(Opt::value);
    let glass_blur_override = s.opts.iter().find(|o| o.def.target == Target::Ours(Ours::GlassBlurRefraction)).and_then(Opt::value);
    let wake_dist_override = s.opts.iter().find(|o| o.def.target == Target::Ours(Ours::WakeDistance)).and_then(Opt::value);
    let mut ours = Vec::new();
    // SAFETY: by contract; the places of the fields are the table's.
    unsafe {
        for o in &mut s.opts {
            let Some(was) = block.has(o.def.target) else { continue };
            // (The engine is just being given another black level for a moment: [`late`].)
            if o.def.key == "hdr_black_level" && late::keeps(was) {
                continue;
            }
            let own = *o.own.get_or_insert(was);
            let requested = if o.value().is_some() {
                o.value()
            } else {
                match o.def.key {
                    "sync_interval" => vsync_override,
                    "directional_shadow_quality" => sun_res_override,
                    "alpha_transmission" => glass_blur_override,
                    "water_tessellation_quality" => wake_dist_override.map(|v| v.clamp(0.0, 3.0)),
                    _ => None,
                }
            };
            let requested = if o.def.key == "water_tessellation_quality" {
                requested.map(|v| v.clamp(0.0, 3.0))
            } else {
                requested
            };
            let now = counts(o.def.key, requested, own).or_else(|| at_distance(o.def.key, own, scale?));
            if let Some(v) = now {
                block.takes(o.def.target, v);
                ours.push(format!("{} = {} (it had {})", o.def.key, o.text(v), o.text(was)));
            }
        }
        if first && tracing::enabled!(tracing::Level::INFO) {
            for o in &s.opts {
                if matches!(o.def.key, "particle_quality" | "volumetrics_quality" | "volumetrics_lighting_quality"
                    | "volumetrics_raymarch_resolution_unclamped" | "timecycle_quality" | "shadow_particle_shadows")
                    && let Some(actual) = block.has(o.def.target)
                {
                    tracing::info!("V708_AIR field={} startup_block={} requested={:?}", o.def.key, o.text(actual), o.value());
                } else if larp_game::settings::is_rage_pass_cvar(o.def.key)
                    && let Some(actual) = block.has(o.def.target)
                {
                    tracing::info!("V709_RAGE_PASS field={} startup_block={} requested={:?}", o.def.key, o.text(actual), o.value());
                }
            }
        }
        tell_distance(&s.opts, scale);
        // The size of the picture is settled once: the engine makes its pictures once.
        if let Some(o) = s.opts.iter().find(|o| o.def.at_launch()) {
            let (w, h) = size_of(block.has(o.def.target).unwrap_or_default());
            let chosen = chosen(&s.opts).map(|(shape, _)| shape.output);
            let (w, h) = *s.output.get_or_insert_with(|| chosen.unwrap_or_else(|| shape::listed((w, h))));
            block.takes(o.def.target, size(w, h));
            interface(block, (w, h));
            ours.push(format!("the picture is {w}x{h}"));
        }
    }
    first.then(|| ours.join(", "))
}

/// The engine can draw its interface into a picture of its own over the other one. It is to have one of 3840x2160 (of the
/// picture's shape if it is laid out for that: [`engine::wide`]) unless the picture is as large
/// itself and there is no room for both: the memory is measured for that ([`engine::budget`]).
///
/// # Safety
/// As for [`applying`].
unsafe fn interface(block: Block, output: (u32, u32)) {
    const OWN: usize = 0x638;
    const WIDTH: usize = 0x63C;
    const HEIGHT: usize = 0x640;
    // SAFETY: by contract; read in the engine's code.
    unsafe {
        // (A size the engine kept itself is not measured for yet.)
        if output == (3840, 2160)
            && let Some(&base) = BASE.get()
            && let Err(why) = engine::budget::fit(base, output.0, output.1)
        {
            tracing::warn!("{why}");
        }
        if output == (3840, 2160) && !engine::budget::has_room_apart() {
            block.put(OWN, Kind::Bool, 0.0);
        } else {
            block.put(OWN, Kind::Bool, 1.0);
            let (width, height) = engine::wide::plane().unwrap_or((3840, 2160));
            block.put(WIDTH, Kind::U32, f64::from(width));
            block.put(HEIGHT, Kind::U32, f64::from(height));
        }
    }
}

static BASE: OnceLock<usize> = OnceLock::new();
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);

extern "system" fn apply(manager: usize, block: *mut u8, flag: u32) -> u64 {
    let want_capture = capture::enabled();
    let mut raw_before = [0u8; BLOCK_SIZE];
    if want_capture {
        // SAFETY: `block` is a live `BLOCK_SIZE` (0x6F8) RAGE settings block handed to `apply`.
        unsafe { std::ptr::copy_nonoverlapping(block, raw_before.as_mut_ptr(), BLOCK_SIZE) };
    }
    let mut capture_payload: Option<(PathBuf, Vec<capture::CatalogRow>)> = None;
    let told = state().as_mut().map(|s| {
        let given = s.opts.iter().any(|o| o.def.at_launch() && o.value().is_some());
        // SAFETY: the engine's settings, which it is about to copy.
        let said = unsafe { applying(s, Block(block)) };
        if want_capture {
            let rows = s
                .opts
                .iter()
                .map(|o| {
                    let own = o.own.map(|v| capture::format_raw_value(o.def, v));
                    let run = o.value().map(|v| o.text(v));
                    capture::row(o.def, own, run, o.env.is_some(), when_of(o.def))
                })
                .collect();
            capture_payload = Some((s.path.clone(), rows));
        }
        (said, s.output.filter(|_| !given))
    });
    let capture_pre = if want_capture {
        let base = BASE.get().copied().unwrap_or(0);
        Some(capture::prepare_pre_apply(manager, base))
    } else {
        None
    };
    let mut raw_after = [0u8; BLOCK_SIZE];
    if capture_payload.is_some() {
        // SAFETY: `block` is still the live `BLOCK_SIZE` RAGE settings block on this thread.
        unsafe { std::ptr::copy_nonoverlapping(block, raw_after.as_mut_ptr(), BLOCK_SIZE) };
    }
    if let Some((Some(said), output)) = told {
        tracing::info!("settings: the engine's first ones: {said}");
        // (A size it kept itself is not known before.)
        if let (Some((w, h)), Some(&base)) = (output, BASE.get()) {
            // SAFETY: the program of this build, which makes its pictures after this.
            if let Err(why) = unsafe { engine::budget::fit(base, w, h) } {
                tracing::error!("{why}");
            }
        }
    }
    // Ensure Wave D3.7 sub-pass tables (`0x06B4_D760` & `.bss 0x0842_0D80`) are synchronized
    // after CRT static init and right before RAGE runs `original()` (`VOL_INIT` / RT init).
    engine::subpass::apply_before_settings_commit();
    // SAFETY: the engine's function, with its own arguments.
    let result = unsafe {
        let original: extern "system" fn(usize, *mut u8, u32) -> u64 = std::mem::transmute(ORIGINAL.load(Relaxed));
        original(manager, block, flag)
    };
    if let (Some(pre), Some((settings_path, rows))) = (capture_pre, capture_payload) {
        let current_at = engine::places().ok().and_then(|p| p.settings.as_ref()).map_or(0, |m| m.current_at);
        let base = BASE.get().copied().unwrap_or(0);
        capture::finish_post_apply(pre, manager, current_at, flag, &raw_before, &raw_after, &settings_path, base, rows);
    }
    result
}

/// Something waits for the engine to hear of it.
static CHANGED: AtomicBool = AtomicBool::new(false);
static ASKED: AtomicUsize = AtomicUsize::new(0);
/// So much memory of the card's may be in pictures the engine gave up for the change before when it hears of the next: a change may have it make
/// all of them anew, and there is not room for many sets of them.
const GIVEN_UP: u64 = 512 << 20;
/// What the option for how far things are drawn changes ([`at_distance`]).
const BY_DISTANCE: [&str; 3] = ["lod_scale", "grass_lod", "small_cull_threshold"];

/// Puts what the player changed into a copy of the engine's settings. What it was, for the log.
///
/// # Safety
/// As for [`applying`].
unsafe fn changing(s: &mut State, block: Block) -> String {
    let changed = std::mem::take(&mut s.changed);
    let farther = changed.contains(&"draw_scale");
    // (An upscaler is no setting of the engine's; what fits it is.)
    let larger = changed.contains(&"upscaler");
    let scale = s.opts.iter().find(|o| o.def.target == Target::DrawScale).and_then(Opt::value);
    let vsync_override = s.opts.iter().find(|o| o.def.target == Target::Ours(Ours::Vsync)).and_then(Opt::value);
    let sun_res_override = s.opts.iter().find(|o| o.def.target == Target::Ours(Ours::SunShadowResolution)).and_then(Opt::value);
    let glass_blur_override = s.opts.iter().find(|o| o.def.target == Target::Ours(Ours::GlassBlurRefraction)).and_then(Opt::value);
    let wake_dist_override = s.opts.iter().find(|o| o.def.target == Target::Ours(Ours::WakeDistance)).and_then(Opt::value);
    tell_distance(&s.opts, scale);
    let mut given = Vec::new();
    for o in &s.opts {
        let key = o.def.key;
        let Some(own) = o.own.filter(|_| changed.contains(&key) || (farther && BY_DISTANCE.contains(&key)) || (larger && held::BY_UPSCALER.contains(&key))) else { continue };
        let requested = if o.value().is_some() {
            o.value()
        } else {
            match key {
                "sync_interval" => vsync_override,
                "directional_shadow_quality" => sun_res_override,
                "alpha_transmission" => glass_blur_override,
                "water_tessellation_quality" => wake_dist_override.map(|v| v.clamp(0.0, 3.0)),
                _ => None,
            }
        };
        let requested = if key == "water_tessellation_quality" {
            requested.map(|v| v.clamp(0.0, 3.0))
        } else {
            requested
        };
        let v = counts(key, requested, own).or_else(|| at_distance(key, own, scale?)).unwrap_or(own);
        // SAFETY: by contract.
        unsafe { block.takes(o.def.target, v) };
        given.push(format!("{key} = {}", o.text(v)));
    }
    given.join(", ")
}

/// The engine asks once a frame whether its settings want something done. What the player changed meanwhile goes to it then, the way its own menus
/// would change it: a copy of what is current with the new values in it, given to its function for that. It makes them current when it is time.
extern "system" fn asked(manager: usize) -> u64 {
    if late::step_is() != late::Step::Done
        && let Some(m) = engine::places().ok().and_then(|places| places.settings.as_ref())
    {
        // SAFETY: as below.
        unsafe { hdr_again(manager, m) };
    }
    if held::async_turns()
        && let Some(s) = state().as_mut()
    {
        s.changed.push("async_compute_enabled");
        CHANGED.store(true, Release);
    }
    if held::tex_upgrades_turn()
        && let Some(s) = state().as_mut()
    {
        s.changed.push("max_tex_upgrades_per_frame");
        CHANGED.store(true, Release);
    }
    if CHANGED.load(Acquire)
        && crate::render::pictures_given_up() < GIVEN_UP
        && let Some(m) = engine::places().ok().and_then(|places| places.settings.as_ref())
    {
        // SAFETY: the engine's keeper of its settings, on the thread that looks after them.
        unsafe { hand_over(manager, m) };
    }
    // SAFETY: the engine's function, with its own argument.
    let original: extern "system" fn(usize) -> u64 = unsafe { std::mem::transmute(ASKED.load(Relaxed)) };
    original(manager)
}

/// The moment with another black level in HDR ([`late`]).
///
/// # Safety
/// As for [`hand_over`].
unsafe fn hdr_again(manager: usize, m: &SettingsManager) {
    use late::Step;
    static SINCE: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    let step = late::step_is();
    if step == Step::Waits {
        if !late::wanted() {
            return late::step_goes(Step::Done);
        }
        let mut since = SINCE.lock().unwrap_or_else(PoisonError::into_inner);
        if !crate::render::hdr::on() || !crate::render::frames::world_drawn() {
            *since = None;
            return;
        }
        if since.get_or_insert_with(std::time::Instant::now).elapsed() < Duration::from_secs(2) {
            return;
        }
    }
    let Some(at) = SETTINGS.iter().find(|s| s.key == "hdr_black_level").and_then(|s| if let Target::Field { at, .. } = s.target { Some(at) } else { None }) else { return };
    // SAFETY: by contract; as many bytes on both sides, and the copy is ours alone.
    unsafe {
        if waits(manager, m) {
            return;
        }
        let mut copy = vec![0u128; BLOCK_SIZE.div_ceil(16)];
        let block = Block(copy.as_mut_ptr().cast::<u8>());
        std::ptr::copy_nonoverlapping((manager + m.current_at) as *const u8, block.0, BLOCK_SIZE);
        let level = block.get(at, Kind::U32) as u32;
        let to = if step == Step::Waits {
            late::step_goes(Step::Given);
            Some(late::off(level))
        } else {
            late::step_goes(Step::Done);
            late::back(level)
        };
        let Some(to) = to else { return tracing::info!("settings: HDR: the black level is {level} meanwhile, and stays") };
        block.put(at, Kind::U32, f64::from(to));
        let took = give(manager, m, block);
        if !took {
            late::step_goes(Step::Done);
        }
        let why = if step == Step::Waits { "for a moment, so that the picture takes its HDR settings" } else { "again" };
        tracing::info!("settings: HDR: the black level goes from {level} to {to} {why}{}", if took { "" } else { " (the engine changes nothing)" });
    }
}

/// Whether the engine is still at the change before.
///
/// # Safety
/// As for [`hand_over`].
unsafe fn waits(manager: usize, m: &SettingsManager) -> bool {
    // SAFETY: by contract.
    [m.pending_flag_at, m.restart_flag_at].iter().any(|at| unsafe { ((manager + at) as *const u8).read() } != 0)
}

/// Gives the engine a block; whether it changes anything.
///
/// # Safety
/// As for [`hand_over`]; `block` is a whole one.
unsafe fn give(manager: usize, m: &SettingsManager, block: Block) -> bool {
    // SAFETY: the function in the keeper's own table; it copies the block.
    unsafe {
        let table = (manager as *const usize).read();
        let take: extern "system" fn(usize, *const u8) -> u8 = std::mem::transmute(((table + m.set_slot) as *const usize).read());
        take(manager, block.0) & 1 != 0
    }
}

/// # Safety
/// `manager` is the engine's keeper of its settings, as `m` has it, and nobody else is at it.
unsafe fn hand_over(manager: usize, m: &SettingsManager) {
    // SAFETY: by contract.
    if unsafe { waits(manager, m) } {
        // (It is still at the change before: with the next frame, then.)
        return;
    }
    let mut copy = vec![0u128; BLOCK_SIZE.div_ceil(16)];
    let block = copy.as_mut_ptr().cast::<u8>();
    let given = {
        let mut guard = state();
        let Some(s) = guard.as_mut() else { return };
        CHANGED.store(false, Relaxed);
        // SAFETY: as many bytes on both sides; the copy is ours alone.
        unsafe {
            std::ptr::copy_nonoverlapping((manager + m.current_at) as *const u8, block, BLOCK_SIZE);
            changing(s, Block(block))
        }
    };
    if given.is_empty() {
        return;
    }
    // SAFETY: by contract; the block is a whole one of ours.
    let took = unsafe { give(manager, m, Block(block)) };
    tracing::info!("settings: the engine {}: {given}", if took { "changes" } else { "has already" });
}

/// Puts [`applying`] before the engine's own function that makes settings current, and [`asked`] before the one that says whether there are new ones.
///
/// # Safety
/// The program of this build is mapped at `base` and nothing of it runs yet; [`load`] was called.
pub unsafe fn install(base: usize) -> Result<(), String> {
    let _ = BASE.set(base);
    let manager = engine::places()?.settings.as_ref().ok_or("the engine: its settings are not in the table for this build")?;
    let f = &manager.apply;
    // SAFETY: by contract; the bytes are compared.
    unsafe {
        let chosen = state().as_ref().and_then(|s| chosen(&s.opts));
        if let Some((shape::Shape { output: (w, h), smaller }, why)) = chosen {
            // (The game is worth more than the shape of its interface.)
            let wide = engine::wide::install(base, w, h).unwrap_or_else(|why| {
                tracing::error!("{why}; the interface keeps 16:9");
                false
            });
            engine::budget::fit(base, w, h)?;
            if !wide {
                engine::shapes::fit(base, w, h)?;
            }
            crate::render::canvas::set_smaller(smaller);
            if let Some((sw, sh)) = smaller {
                tracing::info!("settings: supersampling: the engine makes {w}x{h}, the window is for {sw}x{sh}");
            }
            if let Some(why) = why {
                tracing::warn!("settings: {why}: it is {w}x{h}");
            }
        }
        let ours = [(f, apply as *const () as usize, &ORIGINAL), (&manager.needs_update, asked as *const () as usize, &ASKED)];
        for (f, ours, original) in ours {
            larp_loader::detour(base + f.rva, f.entry, f.rip_relative, ours, original).map_err(|e| format!("settings: the engine's at +{:#x}: {e}", f.rva))?;
        }
    }
    engine::cutscene_bars::show(wanted(Target::Ours(Ours::CutsceneBars)) != Some(0.0));
    Ok(())
}

#[cfg(test)]
mod tests {
    use larp_game::settings::BLOCK_SIZE;

    use super::*;
    use std::os::windows::fs::OpenOptionsExt as _;

    fn opts(text: &str) -> Vec<Opt> {
        let mut all = options(Path::new("settings.ini"), &file::File::parse(text));
        // (Whoever runs the tests may have some of the variables.)
        all.iter_mut().for_each(|o| o.env = None);
        all
    }

    fn opt<'a>(all: &'a mut [Opt], key: &str) -> &'a mut Opt {
        all.iter_mut().find(|o| o.def.key == key).unwrap()
    }

    fn setting(key: &str) -> &'static Setting {
        SETTINGS.iter().find(|s| s.key == key).unwrap()
    }

    #[test]
    fn mip_offsets_are_not_limited_to_menu_steps() {
        let bias = |text| meant(setting("mip_bias"), text);
        assert_eq!(["-99", " -0.125 ", "1.75", "99"].map(bias), [-16.0, -0.125, 1.75, 16.0].map(Some));
        assert_eq!(["off", "NaN", "inf", "junk"].map(bias), [Some(0.0); 4]);
        assert_eq!(bias("0"), Some(larp_game::settings::MIP_ZERO));
        assert_eq!(bias(" STABLE "), Some(larp_game::settings::MIP_STABLE));
        assert_eq!(bias(" "), None);
    }

    #[test]
    fn title_scale_and_interval_change_only_their_title_fields() {
        let mut all = opts("");
        let (scale, interval) = (crate::scale::wished(), crate::render::refresh::interval());
        let mut bytes = vec![0u8; BLOCK_SIZE];
        let block = Block(bytes.as_mut_ptr());
        for key in ["scaling_mode", "sync_interval"] {
            let o = opt(&mut all, key);
            o.own = Some(0.0);
            for i in 0..o.def.choices.len() {
                assert!(o.select(Some(i)));
                tell(o);
                assert_eq!(crate::scale::wished(), scale);
                assert_eq!(crate::render::refresh::interval(), interval);
            }
        }
        let mut s = State { path: PathBuf::new(), unread: None, turned_off: None, opts: all, output: None, changed: vec!["sync_interval", "scaling_mode"] };
        // SAFETY: the test owns the block.
        unsafe {
            changing(&mut s, block);
            assert_eq!(block.has(setting("scaling_mode").target), Some(10.0));
            assert_eq!(block.has(setting("sync_interval").target), Some(4.0));
        }
    }

    #[test]
    fn hdr_is_saved_for_the_next_display_probe() {
        let mut all = opts("hdr = on\n");
        let hdr = opt(&mut all, "hdr");
        assert!(!hdr.select(choice(hdr.def, "off").unwrap()));
        assert_eq!(hdr.value(), Some(1.0));
        assert_eq!(opt(&mut opts("hdr = off\n"), "hdr").value(), Some(0.0));
    }

    #[test]
    fn pending_choices_survive_an_unrelated_apply_and_rollback_without_going_live() {
        let mut all = opts("global_illumination_quality = medium\nreflection_quality = medium\n");
        for o in &mut all {
            if matches!(when_of(o.def), When::Start(_)) {
                let was = o.value();
                for pick in [Some(0), Some(1), Some(0), None] {
                    assert!(!o.select(pick), "{}", o.def.key);
                    assert_eq!((o.pick, o.value()), (pick, was), "{}", o.def.key);
                }
            }
        }
        for key in ["global_illumination_quality", "reflection_quality", "rt_local_shadows", "tree_tessellation_enabled"] {
            assert!(!opt(&mut all, key).select(Some(0)));
        }
        for key in ["depth_of_field", "vignette", "dark_edges", "heat_haze", "frame_rate"] {
            assert!(opt(&mut all, key).select(Some(0)));
        }
        let mut s = State { path: PathBuf::new(), unread: None, turned_off: None, opts: all, output: Some((1920, 1080)), changed: vec!["frame_rate"] };
        let mut bytes = vec![0u8; BLOCK_SIZE];
        let block = Block(bytes.as_mut_ptr());
        // SAFETY: the test owns the whole settings block.
        unsafe {
            applying(&mut s, block);
            changing(&mut s, block);
            applying(&mut s, block);
            assert_eq!(block.has(setting("global_illumination_quality").target), Some(1.0));
            assert_eq!(block.has(setting("frame_rate").target), Some(setting("frame_rate").choices[0].value));
        }
    }

    #[test]
    fn a_saved_restart_choice_survives_a_failed_save_and_only_runs_after_reload() {
        let folder = std::env::temp_dir().join(format!("tequila-restart-{}", std::process::id()));
        std::fs::create_dir(&folder).unwrap();
        let path = folder.join("settings.ini");
        let key = "global_illumination_quality";
        let initial = "global_illumination_quality = medium\n";
        std::fs::write(&path, initial).unwrap();
        let before = state().replace(State {
            path: path.clone(), unread: None, turned_off: None, opts: opts(initial), output: Some((1920, 1080)), changed: Vec::new(),
        });
        let high = named(key, "high").unwrap();
        choose(key, high).unwrap();
        // A later edit fails. F10 puts back the previously saved choice.
        state().as_mut().unwrap().path = folder.clone();
        assert!(choose(key, None).is_err());
        try_pick(key, high).unwrap();
        let mut current = std::mem::replace(&mut *state(), before).unwrap();
        assert!(current.changed.is_empty());
        let running = opt(&mut current.opts, key);
        assert_eq!((running.pick, running.value()), (high, Some(1.0)));
        let mut reloaded = opts(&std::fs::read_to_string(&path).unwrap());
        assert_eq!(opt(&mut reloaded, key).value(), Some(2.0));
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_dir(&folder).unwrap();
    }

    #[test]
    fn the_last_good_value_counts_and_the_environment_before_it() {
        let mut all = opts("[picture]\nframe_rate = 30\nframe_rate = 40\nframe_rate = 45\nvignette = OFF\nvignette = typo\nheat_haze = off\nheat_haze = default\nwho = 1\nstray\n");
        assert_eq!(opt(&mut all, "frame_rate").value(), Some(40.0));
        assert_eq!((opt(&mut all, "vignette").value(), opt(&mut all, "heat_haze").value()), (Some(0.0), None));
        let rate = opt(&mut all, "frame_rate");
        rate.env = Some(144.0);
        assert_eq!((rate.value(), rate.text(144.0), rate.text(40.0)), (Some(144.0), "144".into(), "40".into()));
    }

    #[test]
    fn a_variable_may_say_it_in_its_own_words() {
        let all = [
            ("frame_rate", "144", Some(144.0)),
            ("frame_rate", "0", None),
            ("frame_rate", "fast", None),
            ("traffic_density", "75%", Some(0.75)),
            ("traffic_density", "0.5", Some(0.5)),
            ("traffic_density", "9", None),
            ("display_mode", " Windowed ", Some(0.0)),
            ("display_mode", "fullscreen", Some(1.0)),
            ("resolution", "2560x1440", Some(size(2560, 1440))),
            ("resolution", "2560x1441", None),
            ("hdr", "true", Some(1.0)),
            ("upscaler", "off", Some(0.0)),
            ("first_person", "1", Some(1.0)),
            ("exposure", "-0.3", Some(-0.3)),
            ("exposure", "+0.5", Some(0.5)),
            ("exposure", "off", Some(0.0)),
            ("exposure", "3", None),
            ("hud_scale", "75%", Some(0.75)),
            ("hud_scale", "2", None),
            ("hud_placement", "Screen Edges", Some(1.0)),
            ("frame_generation", "1", Some(1.0)),
            ("frame_generation", "4", Some(3.0)),
            ("frame_generation", "4x", Some(3.0)),
            ("frame_generation", "7", None),
            ("frame_generation", "true", None),
            ("frame_generation", "02", None),
            ("frame_generator", "3", Some(3.0)),
            ("frame_generator", "XeSS", Some(3.0)),
            ("frame_generator", "off", None),
            ("upscaler", "yes", None),
            ("reflex", "BOOST", Some(2.0)),
            ("reflex", "2", None),
            ("reflex", "yes", None),
            ("frame_warp_reach", " -2 ", Some(0.5)),
            ("frame_warp_reach", "17", Some(15.0)),
            ("frame_warp_reach", "1.9", Some(f64::from(1.9f32))),
            ("frame_warp_reach", "2°", None),
            ("frame_warp_reach", "1e50", None),
            ("frame_warp_reach", "NaN", None),
            ("draw_scale", "50%", Some(0.5)),
            ("panel_scale", "120", Some(1.2)),
            ("panel_scale", "1.2", Some(1.2)),
            ("panel_scale", "60%", None),
            ("panel_opacity", "20%", Some(0.2)),
            ("hdr_paper_white", "203", Some(203.0)),
            ("hdr_paper_white", "9000", Some(500.0)),
            ("upscaler_mode", "0.5", Some(0.5)),
            ("upscaler_mode", "0.2", None),
            ("ray_reconstruction", "yes", Some(1.0)),
            ("adapter", "#2", Some(2.0)),
            ("adapter", "0", None),
            ("pace", "auto", Some(-1.0)),
            ("pace", "8", Some(8.0)),
            ("pause_idle", "90", Some(90.0)),
            ("dsp_gain", "150%", Some(1.5)),
            ("skip_intro", "all", Some(2.0)),
            ("sun_shadow_resolution", "1280", Some(1.0)),
            ("sun_shadow_resolution", "1536", Some(0.0)),
            ("sun_shadow_resolution", "2048", Some(2.0)),
            ("sun_shadow_resolution", "4096", Some(3.0)),
            ("bounced_light_detail", "low", Some(0.0)),
            ("bounced_light_detail", "ultra", Some(3.0)),
            ("gi_update_rate", "50%", Some(1.0)),
            ("gi_update_rate", "reduced 25%", Some(2.0)),
            ("gi_update_rate", "fast", Some(3.0)),
            ("cloud_shadows", "512", Some(512.0)),
            ("cloud_shadows", "high", Some(1536.0)),
            ("cloud_shadows", "2048", Some(2048.0)),
            ("full_res_reflections", "on", Some(1.0)),
            ("highlights_in_reflections", "on", Some(1.0)),
            ("rt_denoiser_quality", "fast", Some(0.0)),
            ("rt_denoiser_quality", "crisp", Some(1.0)),
            ("rt_denoiser_quality", "raw", Some(3.0)),
            ("glass_blur_refraction", "off", Some(0.0)),
            ("glass_blur_refraction", "high", Some(2.0)),
            ("wake_distance", "64m", Some(0.0)),
            ("wake_distance", "-1", Some(0.0)),
            ("wake_distance", "128m", Some(0.0)),
            ("wake_distance", "256m ultra", Some(3.0)),
        ];
        for (key, text, want) in all {
            assert_eq!(meant(setting(key), text), want, "{key}={text}");
        }
    }

    #[test]
    fn wave_d37_block_bridged_knobs_write_exact_retail_csettings_fields() {
        // Legacy `wake_distance = 64m` in settings.ini MUST migrate safely to `128m` (`0.0`) and never write `-1.0` to `+0x60C`!
        let all = opts("sun_shadow_resolution = 1536\nglass_blur_refraction = low\nwake_distance = 64m\n");
        let mut bytes = vec![0u8; BLOCK_SIZE];
        let block = Block(bytes.as_mut_ptr());
        // Seed Series S defaults: 0x4A0=1 (1280), 0x4F4=2 (high), 0x60C=0 (128m).
        unsafe {
            block.put(0x4A0, Kind::I32, 1.0);
            block.put(0x4F4, Kind::I32, 2.0);
            block.put(0x60C, Kind::I32, 0.0);
        }
        let mut s = State {
            path: PathBuf::new(),
            unread: None,
            turned_off: None,
            opts: all,
            output: Some((1920, 1080)),
            changed: Vec::new(),
        };
        unsafe {
            applying(&mut s, block);
            assert_eq!(block.get(0x4A0, Kind::I32), 0.0, "1536 must map to retail tier 0");
            assert_eq!(block.get(0x4F4, Kind::I32), 0.0, "glass blur low must map to 0");
            assert_eq!(block.get(0x60C, Kind::I32), 0.0, "legacy wake 64m must clamp safely to 0 (128m), never -1");
        }
        // Live update via changing(): switch to 4096 / high / 256m ultra.
        opt(&mut s.opts, "sun_shadow_resolution").select(Some(3)); // 4096 -> 3.0
        opt(&mut s.opts, "glass_blur_refraction").select(Some(1)); // high -> 2.0
        opt(&mut s.opts, "wake_distance").select(Some(3));         // 256m ultra -> 3.0
        s.changed = vec!["directional_shadow_quality", "alpha_transmission", "water_tessellation_quality"];
        unsafe {
            changing(&mut s, block);
            assert_eq!(block.get(0x4A0, Kind::I32), 3.0, "4096 must map to retail tier 3");
            assert_eq!(block.get(0x4F4, Kind::I32), 2.0, "glass blur high must map to retail own 2");
            assert_eq!(block.get(0x60C, Kind::I32), 3.0, "wake 256m ultra must map to 3");
        }
    }

    #[test]
    fn the_log_names_what_cannot_be_done_yet() {
        let text = "reflex = on\nhdr = off\ndepth_of_field = off\nvignette = on\naim_vignette = off\nframe_generation = 2x\nframe_generator = dlss\nray_reconstruction = off\nframe_rate = 60\npanel_scale = 100%\n";
        let missing: Vec<_> = opts(text).iter().filter(|o| o.value().is_some() && idle(o.def)).map(|o| o.def.key).collect();
        let mut want: Vec<&str> = vec![];
        want.sort_by_key(|k| SETTINGS.iter().position(|s| s.key == *k));
        assert_eq!(missing, want);
    }

    /// One file for both ways to run the game: what this program does not know stays as it is, and so does the size of the picture.
    #[test]
    fn a_file_of_tequilas_is_read_and_kept() {
        let theirs = "[picture]\nresolution = 2560x1440\ndraw_scale = 70%\nupscaler = xess\nupscaler_mode = auto\nframe_generation = 4x\nframe_warp = on\nframe_warp_reach = 2.5\nbeer_rr = off\n\
            hdr_paper_white = 203\npanel_opacity = 65%\nperf_alerts = always\nrain_fix = off\nsomething_new = 7\n[untested]\ntex_lod_scale_global = 2\n[layer]\npipeline_cache_dir = D:\\a\n";
        let mut all = opts(theirs);
        let mut value = |key: &str| opt(&mut all, key).value();
        assert_eq!((value("resolution"), value("draw_scale"), value("tex_lod_scale_global")), (None, Some(0.7), Some(2.0)));
        assert_eq!((value("frame_warp"), value("frame_warp_reach"), value("frame_generation")), (Some(1.0), Some(2.5), Some(3.0)));
        assert_eq!((value("upscaler"), value("upscaler_mode"), value("hdr_paper_white")), (Some(3.0), None, Some(203.0)));
        assert_eq!((value("panel_opacity"), value("perf_alerts"), value("rain_fix")), (Some(0.65), Some(2.0), Some(0.0)));
        let mut file = file::File::parse(theirs);
        assert_eq!(file.strays().count(), 0);
        file.set("draw_scale", "50%", "picture");
        assert_eq!(file.text(), theirs.replace("70%", "50%"));
    }

    /// Both actual launcher detail tables, including intentional safety
    /// clamps. The test reader only accepts flat maps of quoted strings.
    #[test]
    fn the_launchers_presets_count_in_full() {
        let source = include_str!("../../../../../launcher/src/detail.json");
        let quoted = |s: &'static str| s.trim().strip_prefix('"').and_then(|v| v.strip_suffix('"')).unwrap();
        for (name, count) in [("seriesX", 21), ("ps5Pro", 47)] {
            let from = source.split_once(&format!(r#""{name}""#)).expect(name).1;
            let block = from.trim_start().strip_prefix(':').unwrap().trim_start().strip_prefix('{').unwrap().split_once('}').unwrap().0;
            let preset: Vec<_> = block.split(',').map(|row| {
                let (key, value) = row.split_once(':').unwrap();
                (quoted(key), quoted(value))
            }).collect();
            assert_eq!(preset.len(), count);
            assert_eq!(preset.iter().map(|p| p.0).collect::<std::collections::HashSet<_>>().len(), count);
            let text: String = preset.iter().map(|(key, value)| format!("{key} = {value}\n")).collect();
            let mut all = opts(&text);
            for (key, value) in preset {
                let o = opt(&mut all, key);
                assert!(!idle(o.def) && !o.def.at_launch() && !until_the_end(o.def), "{name}: {key} does nothing here");
                let wants = o.def.choices.iter().find(|c| c.text == value).map(|c| c.value);
                assert_eq!(wants.is_none(), value == "default", "{name}: {key} has no {value}");
                assert_eq!(o.value(), wants, "{name}: {key} = {value}");
                let goes = match o.def.target {
                    Target::Field { at, .. } => {
                        for own in [0.0, 1.0, 3.0] {
                            let actual = counts(o.def.key, wants, own);
                            let expected = match key {
                                "directional_screen_space_shadow_quality" | "volumetrics_raymarch_resolution_unclamped"
                                    | "vrs_enabled" | "tree_tessellation_enabled" => Some(0.0),
                                "tree_quality" | "imposter_quality" => wants.map(|v| v.min(own)),
                                "async_compute_enabled" if actual == Some(0.0) => Some(0.0),
                                _ => wants,
                            };
                            assert_eq!(actual, expected, "{name}: {key} = {value} with own={own}");
                        }
                        format!("the engine's settings, {at:#x}")
                    }
                    ours => format!("{ours:?}"),
                };
                println!("{name}: {key} = {value} -> {goes} {:?}", o.value());
            }
        }
    }

    /// The model of Ray Reconstruction is the menu's alone.
    #[test]
    fn what_is_chosen_until_the_end_is_not_in_the_file() {
        assert_eq!(opt(&mut opts("rr_preset = f\n"), "rr_preset").value(), None);
        assert!(!file::default_text().contains("rr_preset"));
        assert_eq!(keep_chosen(Path::new("Z:/nowhere/settings.ini"), setting("rr_preset")), Ok(()));
    }

    /// Every option Tequila's own file has stands in a new one, in the same section and order, and nothing of the size.
    #[test]
    fn a_new_file_has_every_option_at_its_default() {
        let text = file::default_text();
        let file = file::File::parse(&text);
        let keys: Vec<_> = file.entries().map(|e| (e.key, e.value)).collect();
        let of = |page| SETTINGS.iter().filter(move |s| s.page == page && !s.at_launch() && !until_the_end(s)).map(|s| (s.key, "default"));
        assert_eq!(keys, of(larp_game::settings::Page::Picture).chain(of(larp_game::settings::Page::Untested)).collect::<Vec<_>>());
        assert!(opts(&text).iter().all(|o| o.value().is_none()));
    }

    #[test]
    fn a_choice_changes_one_line_of_the_players_file() {
        let folder = std::env::temp_dir().join(format!("tequila-settings-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("settings.ini");
        // None yet: all of it is written, and reads as nothing set.
        keep(&path, setting("first_person"), "on").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let set: Vec<_> = opts(&text).iter().filter(|o| o.value().is_some()).map(|o| o.def.key).collect();
        assert_eq!(set, ["first_person"]);
        // The player's own, with notes, other line ends and keys nobody here knows.
        let theirs = "; mine\r\n[picture]\r\nhdr = on ; for the TV\r\nsync_interval_of_mine = 1\r\nfirst_person = on\r\n";
        std::fs::write(&path, theirs).unwrap();
        keep(&path, setting("first_person"), "off").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), theirs.replace("first_person = on", "first_person = off"));
        // Somebody else wrote it meanwhile: theirs stays.
        assert!(write(&path, Some("what it was"), "ours").is_err());
        assert!(write(&path, None, "ours").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), theirs.replace("first_person = on", "first_person = off"));
        // Written with an editor that takes two bytes for a letter: read all the same, and written the usual way.
        let wide = |text: &str| [vec![0xFF, 0xFE], text.encode_utf16().flat_map(u16::to_le_bytes).collect()].concat();
        std::fs::write(&path, wide(theirs)).unwrap();
        keep(&path, setting("first_person"), "off").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), theirs.replace("first_person = on", "first_person = off"));
        // Somebody has it for himself for a moment.
        let held = std::fs::File::options().read(true).share_mode(0).open(&path).unwrap();
        assert!(std::fs::read(&path).is_err());
        std::thread::scope(|s| {
            s.spawn(move || {
                std::thread::sleep(Duration::from_millis(200));
                drop(held);
            });
            keep(&path, setting("first_person"), "on").unwrap();
        });
        assert_eq!(std::fs::read_to_string(&path).unwrap(), theirs);
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1, "nothing is left over");
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn the_engines_settings_get_the_players_and_keep_the_rest() {
        let mut block = vec![0u8; BLOCK_SIZE];
        let b = Block(block.as_mut_ptr());
        let field = |key: &str| match setting(key).target {
            Target::Field { at, kind } => (at, kind),
            _ => panic!("{key} is no field"),
        };
        let (rate, lod, grass, small) = (field("frame_rate"), field("lod_scale"), field("grass_lod"), field("small_cull_threshold"));
        let Target::OutputSize { width_at, height_at } = setting("resolution").target else { panic!() };
        // SAFETY: a block of this test's.
        unsafe {
            let fill = || {
                b.put(rate.0, rate.1, 30.0);
                b.put(lod.0, lod.1, 1.0);
                b.put(grass.0, grass.1, 0.5);
                b.put(small.0, small.1, 0.0);
                b.put(width_at, Kind::U32, 1920.0);
                b.put(height_at, Kind::U32, 1200.0);
                b.put(0x638, Kind::Bool, 0.0);
            };
            fill();
            let mut s = State { path: PathBuf::new(), unread: None, turned_off: None, opts: opts("frame_rate = 60\ngrass_lod = default\n"), output: None, changed: Vec::new() };
            opt(&mut s.opts, "draw_scale").env = Some(0.5);
            let said = applying(&mut s, b).unwrap();
            assert!(said.contains("frame_rate = 60 (it had 30)") && said.contains("the picture is 1920x1080"), "{said}");
            let near = |a: f64, b: f64| assert!((a - b).abs() < 1e-5, "{a} {b}");
            near(b.get(rate.0, rate.1), 60.0);
            near(b.get(lod.0, lod.1), 0.5);
            near(b.get(grass.0, grass.1), 0.25);
            near(b.get(small.0, small.1), 1.25);
            // The size the engine does not have, and nobody chose, became one it has, and the interface has its own picture.
            assert_eq!((b.get(width_at, Kind::U32), b.get(height_at, Kind::U32)), (1920.0, 1080.0));
            assert_eq!([0x638, 0x63C, 0x640].map(|at| b.get(at, if at == 0x638 { Kind::Bool } else { Kind::U32 })), [1.0, 3840.0, 2160.0]);
            // Again: the same comes out of it, and nothing is said.
            fill();
            assert_eq!(applying(&mut s, b), None);
            near(b.get(lod.0, lod.1), 0.5);
            assert_eq!(b.get(height_at, Kind::U32), 1080.0);
            // As large as the interface's picture: it needs none.
            let mut s = State { path: PathBuf::new(), unread: None, turned_off: None, opts: opts(""), output: None, changed: Vec::new() };
            b.put(width_at, Kind::U32, 3840.0);
            b.put(height_at, Kind::U32, 2160.0);
            assert!(applying(&mut s, b).unwrap().ends_with("the picture is 3840x2160"));
            assert_eq!(b.get(0x638, Kind::Bool), 0.0);
        }
        // One the player chose stays; another shape and a larger picture come out of the options together.
        let of = |text: &str| {
            let (size, rest) = text.split_once('\n').unwrap();
            let mut all = opts(rest);
            let o = opt(&mut all, "resolution");
            o.env = size.strip_prefix("resolution = ").and_then(|size| meant(o.def, size));
            chosen(&all).map(|(shape, _)| (shape.output, shape.smaller))
        };
        assert_eq!(of("resolution = 3440x1440\n"), Some(((3440, 1440), None)));
        assert_eq!(of("\naspect_ratio = 21:9\n"), None);
        if std::env::var_os("LARP_CONSOLE").is_none() {
            assert_eq!(of("resolution = 2560x1440\naspect_ratio = 21:9\n"), Some(((3440, 1440), None)));
            assert_eq!(of("resolution = 2560x1440\nsupersampling = 1.5\n"), Some(((3840, 2160), Some((2560, 1440)))));
        }
    }

    #[test]
    fn a_change_goes_into_a_copy_of_what_the_engine_has() {
        let at = |key: &str| match setting(key).target {
            Target::Field { at, kind } => (at, kind),
            _ => unreachable!(),
        };
        let mut bytes = vec![0u8; BLOCK_SIZE];
        let block = Block(bytes.as_mut_ptr());
        // SAFETY: this test's own.
        let get = |key: &str| unsafe { block.get(at(key).0, at(key).1) };
        let put = |key: &str, v| unsafe { block.put(at(key).0, at(key).1, v) };
        put("frame_rate", 30.0);
        put("lod_scale", 1.0);
        put("small_cull_threshold", 1.0);
        let mut s = State { path: PathBuf::new(), unread: None, turned_off: None, opts: opts("frame_rate = 60\n"), output: Some((2560, 1440)), changed: Vec::new() };
        // SAFETY: as above.
        let turn = |s: &mut State| unsafe { changing(s, block) };
        // (What the engine had by itself is known from its first settings.)
        for o in &mut s.opts {
            // SAFETY: as above.
            o.own = unsafe { block.has(o.def.target) };
        }
        assert_eq!(turn(&mut s), "");
        let pick = |s: &mut State, key: &'static str, text: &str| {
            let o = s.opts.iter_mut().find(|o| o.def.key == key).unwrap();
            assert!(o.select(choice(o.def, text).unwrap()));
            s.changed.push(key);
        };
        pick(&mut s, "frame_rate", "default");
        assert_eq!((turn(&mut s).as_str(), get("frame_rate")), ("frame_rate = 30", 30.0));
        // How far things are drawn is three fields, except what the player has set by itself.
        pick(&mut s, "draw_scale", "50%");
        pick(&mut s, "small_cull_threshold", "4");
        turn(&mut s);
        assert_eq!((get("lod_scale"), get("small_cull_threshold"), get("grass_lod")), (0.5, 4.0, 0.0));
        pick(&mut s, "draw_scale", "default");
        pick(&mut s, "small_cull_threshold", "default");
        turn(&mut s);
        assert_eq!((get("lod_scale"), get("small_cull_threshold")), (1.0, 1.0));
        assert!(s.changed.is_empty());
    }

    #[test]
    fn a_model_is_a_letter_or_its_number() {
        let of = |key: &str| SETTINGS.iter().find(|d| d.key == key).unwrap();
        for key in ["dlss_preset", "rr_preset"] {
            assert_eq!(["E", " e ", "5", "0", "p", "off"].map(|t| meant(of(key), t)), [Some(5.0), Some(5.0), Some(5.0), Some(0.0), None, None]);
        }
        assert_eq!(meant(of("rr_preset"), "16"), None);
        assert_eq!(["16", "4294967295", "4294967296", "auto"].map(|s| meant(of("dlss_preset"), s)), [Some(16.0), Some(f64::from(u32::MAX)), None, None]);
        // Each choice's word is the letter of its number.
        assert!(["dlss_preset", "rr_preset"].iter().flat_map(|k| of(k).choices.iter().map(move |c| (k, c))).all(|(k, c)| meant(of(k), c.text) == Some(c.value)));
    }

    #[test]
    fn what_the_card_was_lost_with_is_off_at_the_next_start_and_only_then() {
        let at = std::env::temp_dir().join(format!("tequila-lost-{}", std::process::id()));
        std::fs::create_dir_all(&at).unwrap();
        let path = at.join("settings.ini");
        std::fs::write(&path, "neural_rendering = on\nvignette = on\n").unwrap();
        let start = || {
            let text = std::fs::read_to_string(&path).unwrap();
            let mut opts = options(&path, &file::File::parse(&text));
            let off = without_what_lost_the_card(&path, &mut opts);
            (off.map(|(key, _)| key), opts.iter().find(|o| o.def.key == "neural_rendering").unwrap().value())
        };
        assert_eq!(start(), (None, Some(1.0)));
        std::fs::write(loss(&path), "neural_rendering").unwrap();
        assert_eq!(start(), (Some("neural_rendering"), Some(0.0)));
        // The file has it, and the player may turn it on again.
        assert_eq!(start(), (None, Some(0.0)));
        keep(&path, SETTINGS.iter().find(|d| d.key == "neural_rendering").unwrap(), "on").unwrap();
        assert_eq!(start(), (None, Some(1.0)));
        assert!(std::fs::read_to_string(&path).unwrap().contains("vignette = on"));
        std::fs::remove_dir_all(&at).unwrap();
    }

    #[test]
    fn a_blank_adapter_is_the_default() {
        for text in ["adapter =\n", "adapter =   \n", "adapter = #2\n", "adapter = default\n", "adapter\t=\t\n"] {
            let all = opts(text);
            let adapter = all.iter().find(|o| o.def.key == "adapter").unwrap();
            assert_eq!((adapter.pick, adapter.running), (None, None), "{text}");
        }
    }

    #[test]
    fn a_menu_has_only_what_does_something() {
        let hidden: Vec<_> = SETTINGS.iter().filter(|d| idle(d)).map(|d| d.key).collect();
        let something = ["dark_edges", "reflex", "hdr", "ray_reconstruction", "neural_rendering", "neural_rendering_scale", "frame_generation", "frame_generator", "sync_interval", "scaling_mode", "pace"];
        assert!(something.iter().all(|key| !hidden.contains(key)), "{hidden:?}");
        assert!(choose("no such thing", None).is_err());
        assert!(in_vain(Target::HudPlacement, (2560, 1440)) && !in_vain(Target::HudPlacement, (3440, 1440)));
        assert!(in_vain(Target::HudScale, (3840, 2160)) != engine::budget::apart() && !in_vain(Target::HudScale, (2560, 1440)));
    }

    #[test]
    fn wave_d29_rage_pass_startup_helpers_preserve_defaults() {
        let folder = std::env::temp_dir().join(format!("tequila-d29-helpers-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("settings.ini");
        let initial = "[untested]\nglobal_illumination_quality = medium\ndirectional_shadow_quality = high\n";
        std::fs::write(&path, initial).unwrap();
        let before = state().replace(State {
            path: path.clone(),
            unread: None,
            turned_off: None,
            opts: opts(initial),
            output: Some((1920, 1080)),
            changed: Vec::new(),
        });
        assert_eq!(current_output_size(), [1920, 1080]);
        assert_eq!(running_value("global_illumination_quality").as_deref(), Some("medium"));
        assert_eq!(running_value("directional_shadow_quality").as_deref(), Some("high"));
        assert_eq!(running_value("reflection_quality"), None);
        // Choosing a restart-gated cvar keeps running_value at the live baseline until restart.
        let low = named("global_illumination_quality", "low").unwrap();
        choose("global_illumination_quality", low).unwrap();
        assert_eq!(running_value("global_illumination_quality").as_deref(), Some("medium"));
        let _ = std::mem::replace(&mut *state(), before);
        std::fs::remove_dir_all(&folder).ok();
    }
}
