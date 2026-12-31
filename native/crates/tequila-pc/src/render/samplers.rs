//! The engine's samplers (`docs/PC_RENDER.md`, "The device").
//!
//! It describes one in the console's words, which name the fields of the card there, and has 16 bytes for it, into which a description of the PC's
//! does not fit. So what is written there is a number: which one of those made so far it is. What the player has added to the level it reads
//! ([`super::mip_bias`]) goes by how much is drawn for the screen, so it is added when the card is told of the sampler, and again when that changes.
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};

use larp_game::settings::MIP_STABLE;
use windows::Win32::Graphics::Direct3D12::*;

use super::mip_bias::added;
use super::records::Numbers;

const TAG: u32 = u32::from_le_bytes(*b"smPC");
/// Room for as many as differ. (The engine has 128 at a time.)
const ROOM: usize = 4096;

/// A sampler's record.
pub(super) type Record = [u32; 4];
/// `D3D12_SAMPLER_DESC` as words.
pub(super) type Desc = [u32; 13];
/// That without anything added, and the engine's second number for the level.
type Said = [u32; 14];

pub(super) struct Samplers {
    numbers: Numbers<Said>,
    finer: Anisotropy,
    /// What is added to the level they read.
    bias: fn(f32, f32) -> f32,
}

impl Samplers {
    pub(super) fn new() -> Samplers {
        Samplers { numbers: Numbers::new(ROOM), finer: finer(), bias }
    }

    /// What the engine keeps for the sampler it describes. `None`: there is no room for another one.
    pub(super) fn record(&self, described: &[u32; 27]) -> Option<Record> {
        let (d, class) = self.finer.apply_classified(described);
        match class {
            AnisoClass::World16x => {
                WORLD_16X.fetch_add(1, Relaxed);
            }
            AnisoClass::Clamped8x => {
                CLAMPED_8X.fetch_add(1, Relaxed);
            }
            AnisoClass::Untouched => {
                UNTOUCHED.fetch_add(1, Relaxed);
            }
        }
        if self.finer.scope == AnisoScope::Smart {
            let w = WORLD_16X.load(Relaxed);
            let c = CLAMPED_8X.load(Relaxed);
            let u = UNTOUCHED.load(Relaxed);
            let total = w + c + u;
            if total >= 16 && total.is_power_of_two() {
                let world_x = self.finer.samples;
                let clamp_x = world_x.min(8);
                tracing::info!("aniso_smart: world_{world_x}x={w} clamped_{clamp_x}x={c} untouched={u}");
            }
        }
        // SAFETY: 52 bytes of numbers.
        let words = unsafe { (&raw const d).cast::<Desc>().read() };
        let mut said = [described[12]; 14];
        said[..13].copy_from_slice(&words);
        Some([TAG, self.numbers.number(&said)?.into(), 0, 0])
    }

    /// What a record says, with what is to be added now.
    pub(super) fn read(&self, r: &Record) -> Option<D3D12_SAMPLER_DESC> {
        let said = (r[0] == TAG).then(|| self.numbers.at(r[1] as usize)).flatten()?;
        // SAFETY: the 52 bytes of a description, as they were put there.
        let d = unsafe { (&raw const *said).cast::<D3D12_SAMPLER_DESC>().read() };
        Some(moved(d, (self.bias)(d.MipLODBias, f32::from_bits(said[13]))))
    }
}

static WORLD_16X: AtomicU64 = AtomicU64::new(0);
static CLAMPED_8X: AtomicU64 = AtomicU64::new(0);
static UNTOUCHED: AtomicU64 = AtomicU64::new(0);

/// Lock-free snapshot `(world_16x, clamped_8x, untouched)` of smart dynamic sampler AF classifications.
#[cfg(test)]
pub(crate) fn smart_aniso_counts() -> (u64, u64, u64) {
    (WORLD_16X.load(Relaxed), CLAMPED_8X.load(Relaxed), UNTOUCHED.load(Relaxed))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AnisoScope {
    AuthoredOnly,
    RepeatingMaterials,
    Smart,
    AllVisual,
    Off,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AnisoClass {
    World16x,
    Clamped8x,
    Untouched,
}

/// Preserve the Native baseline unless the player explicitly requests a setting.
#[derive(Clone, Copy)]
struct Anisotropy {
    samples: u32,
    scope: AnisoScope,
}

impl Anisotropy {
    fn requested(samples: Option<&str>, force_16: Option<&str>, all: Option<&str>) -> Self {
        Self::requested_with_scope(samples, force_16, all, None)
    }

    fn requested_with_scope(samples: Option<&str>, force_16: Option<&str>, all: Option<&str>, scope: Option<&str>) -> Self {
        let samples = samples.and_then(|v| v.trim().parse::<u32>().ok());
        let on = force_16.map(str::trim).map(str::to_ascii_lowercase);
        let force_off = on.as_deref().is_some_and(|v| matches!(v, "0" | "off" | "false" | "no"));
        let force_on = on.as_deref().is_some_and(|v| matches!(v, "1" | "on" | "true" | "yes"));
        let all_norm = all.map(str::trim).map(str::to_ascii_lowercase);
        let all_off = all_norm.as_deref().is_some_and(|v| matches!(v, "0" | "off" | "false" | "no"));
        let all_on = all_norm.as_deref().is_some_and(|v| matches!(v, "1" | "on" | "true" | "yes"));
        let scope_norm = scope.map(str::trim).map(str::to_ascii_lowercase);

        if force_off {
            return Self { samples: 0, scope: AnisoScope::AuthoredOnly };
        }

        let resolved_samples = samples.map_or(16, |n| n.min(16));
        let resolved_scope = match scope_norm.as_deref() {
            Some("off") => AnisoScope::Off,
            Some("all") if !all_off => AnisoScope::AllVisual,
            Some("smart") if !all_off => AnisoScope::Smart,
            _ if all_off => AnisoScope::Off,
            _ if all_on => AnisoScope::Smart,
            _ if samples.is_some() || force_on => AnisoScope::RepeatingMaterials,
            _ => AnisoScope::AuthoredOnly,
        };
        Self { samples: resolved_samples, scope: resolved_scope }
    }

    fn apply(self, described: &[u32; 27]) -> D3D12_SAMPLER_DESC {
        self.apply_classified(described).0
    }

    fn apply_classified(self, described: &[u32; 27]) -> (D3D12_SAMPLER_DESC, AnisoClass) {
        let mut sampler = plain(described);
        match self.scope {
            AnisoScope::Smart => {
                // Single-mip / point / comparison / min-max / LUT / BORDER(4) samplers stay 100% untouched.
                let u = sampler.AddressU.0;
                let v = sampler.AddressV.0;
                let has_border = u == 4 || v == 4;
                let lod_eligible = sampler.MinLOD.is_finite()
                    && sampler.MaxLOD.is_finite()
                    && sampler.MaxLOD > sampler.MinLOD + 0.5;
                if has_border || !looks(&sampler) || !lod_eligible {
                    return (sampler, AnisoClass::Untouched);
                }
                let filter = sampler.Filter.0;
                // Explicit title anisotropic samplers (Filter == 0x55 / D3D12_FILTER_ANISOTROPIC): 16x AF.
                if filter == D3D12_FILTER_ANISOTROPIC.0 || (filter & 0x40) != 0 {
                    if self.samples >= 2 {
                        sampler.Filter = D3D12_FILTER_ANISOTROPIC;
                        sampler.MaxAnisotropy = sampler.MaxAnisotropy.max(self.samples).min(16);
                        return (sampler, AnisoClass::World16x);
                    }
                    return (sampler, AnisoClass::Untouched);
                }
                // Linear mipmapped visual samplers (MIN_MAG_MIP_LINEAR == 0x15).
                if (filter & 0x15) == 0x15 && self.samples >= 2 {
                    let repeating = matches!(u, 1 | 2 | 5) || matches!(v, 1 | 2 | 5);
                    if repeating {
                        sampler.Filter = D3D12_FILTER_ANISOTROPIC;
                        sampler.MaxAnisotropy = sampler.MaxAnisotropy.max(self.samples).min(16);
                        return (sampler, AnisoClass::World16x);
                    }
                    if u == 3 && v == 3 {
                        sampler.Filter = D3D12_FILTER_ANISOTROPIC;
                        sampler.MaxAnisotropy = sampler.MaxAnisotropy.max(self.samples.min(8)).min(8);
                        return (sampler, AnisoClass::Clamped8x);
                    }
                }
                (sampler, AnisoClass::Untouched)
            }
            AnisoScope::AllVisual => {
                // Skip `BORDER` (4) samplers (shadow/post-process border masks) even under `LARP_ANISO_SCOPE=all` so
                // 16x AF focuses strictly on visual wrap/mirror/clamp material & decal samplers without wasting bandwidth.
                if described[6..8].contains(&4) {
                    return (sampler, AnisoClass::Untouched);
                }
                let promoted = sharpened(sampler, (self.samples, true));
                let class = if promoted.Filter == D3D12_FILTER_ANISOTROPIC {
                    AnisoClass::World16x
                } else {
                    AnisoClass::Untouched
                };
                (promoted, class)
            }
            AnisoScope::RepeatingMaterials => {
                if !material_sampler(described, &sampler) {
                    return (sampler, AnisoClass::Untouched);
                }
                let promoted = sharpened(sampler, (self.samples, true));
                let class = if promoted.Filter == D3D12_FILTER_ANISOTROPIC {
                    AnisoClass::World16x
                } else {
                    AnisoClass::Untouched
                };
                (promoted, class)
            }
            AnisoScope::AuthoredOnly | AnisoScope::Off => {
                let promoted = sharpened(sampler, (self.samples, false));
                let class = if promoted.Filter == D3D12_FILTER_ANISOTROPIC {
                    AnisoClass::World16x
                } else {
                    AnisoClass::Untouched
                };
                (promoted, class)
            }
        }
    }
}

/// Recognize regular title samplers with a repeating material footprint.
/// Clamp or border can also belong to other passes, so do not promote them
/// without proof of material use. Shader-embedded static samplers stay separate.
fn material_sampler(words: &[u32; 27], sampler: &D3D12_SAMPLER_DESC) -> bool {
    matches!(&words[1..6], [1, 1, 2, 0, 0] | [3, 3, 2, 0, 0])
        && words[6..8].iter().all(|&mode| matches!(mode, 1 | 2))
        && matches!(words[8], 1..=3)
        && matches!(words[16], 0 | 1 | 8)
        && sampler.MinLOD.is_finite()
        && sampler.MaxLOD.is_finite()
        && looks(sampler)
}

/// Optional settings.ini override for anisotropic filtering samples (`u32::MAX` = unset; env `LARP_ANISO` wins).
static ASKED_ANISO: AtomicU32 = AtomicU32::new(u32::MAX);
/// Optional settings.ini override for anisotropic scope (`u32::MAX` = unset; 0=smart, 1=repeating, 2=all, 3=off).
static ASKED_ANISO_SCOPE: AtomicU32 = AtomicU32::new(u32::MAX);

pub(crate) fn set_aniso(samples: Option<u32>) {
    ASKED_ANISO.store(samples.unwrap_or(u32::MAX), Relaxed);
}

pub(crate) fn set_aniso_scope(scope: Option<u32>) {
    ASKED_ANISO_SCOPE.store(scope.unwrap_or(u32::MAX), Relaxed);
}

fn finer() -> Anisotropy {
    static SAID: OnceLock<Anisotropy> = OnceLock::new();
    *SAID.get_or_init(|| {
        let var = |name| std::env::var(name).ok();
        let samples_opt = var("LARP_ANISO").or_else(|| match ASKED_ANISO.load(Relaxed) {
            u32::MAX => None,
            n => Some(n.to_string()),
        });
        let scope_opt = var("LARP_ANISO_SCOPE").or_else(|| match ASKED_ANISO_SCOPE.load(Relaxed) {
            0 => Some("smart".into()),
            1 => Some("repeating".into()),
            2 => Some("all".into()),
            3 => Some("off".into()),
            _ => None,
        });
        let force_16_opt = var("LARP_ANISO_16").or_else(|| {
            if ASKED_ANISO.load(Relaxed) == 0 { Some("0".into()) } else { None }
        });
        let a = Anisotropy::requested_with_scope(
            samples_opt.as_deref(),
            force_16_opt.as_deref(),
            var("LARP_ANISO_ALL").as_deref(),
            scope_opt.as_deref(),
        );
        let scope_name = match a.scope {
            AnisoScope::Smart => "smart",
            AnisoScope::AllVisual => "all_visual",
            AnisoScope::RepeatingMaterials => "repeating_materials",
            AnisoScope::AuthoredOnly => "authored_only",
            AnisoScope::Off => "off",
        };
        tracing::info!("PC renderer: samplers anisotropy={}x scope={scope_name}", a.samples);
        a
    })
}

/// Whether the anisotropic samplers programs have of their own take 16 texels too ([`super::sampler_places::texels`]): where [`finer`] says 16, as only
/// such ones have a place that lasts. Rollback: `LARP_PC_STATIC_ANISO=0`.
pub(super) fn programs_finer() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = in_programs(finer().samples, super::dlss_inputs::says("LARP_PC_STATIC_ANISO"));
        tracing::info!(on, "PC renderer: 16 texels for the anisotropic samplers in programs (LARP_PC_STATIC_ANISO)");
        on
    })
}

fn in_programs(texels: u32, wanted: bool) -> bool {
    wanted && texels == 16
}

/// What the player wants added to the level of every sampler of surfaces, the bits of it ([`larp_game::settings::Target::MipBias`]).
static BIAS: AtomicU32 = AtomicU32::new((MIP_STABLE as f32).to_bits());

/// Counts from the next frame on ([`goes_by`]).
pub(crate) fn set_bias(bias: Option<f64>) {
    BIAS.store((bias.unwrap_or(MIP_STABLE) as f32).to_bits(), Relaxed);
}

/// What it goes by now: where this changes, what the card was told is out of date.
pub(super) fn goes_by() -> (u32, u32) {
    (BIAS.load(Relaxed), super::upscaler::drawn_part().map_or(0, f32::to_bits))
}

/// For a sampler with these two numbers of the engine's.
fn bias(own: f32, second: f32) -> f32 {
    let (wanted, part) = (f32::from_bits(BIAS.load(Relaxed)), super::upscaler::drawn_part());
    static SAID: AtomicU32 = AtomicU32::new(u32::MAX);
    static OPT: OnceLock<bool> = OnceLock::new();
    let most = added(wanted, part, 0.0, 0.0);
    let bits = most.to_bits();
    if (!*OPT.get_or_init(|| super::dlss_inputs::says("LARP_PC_SAMPLERS_OPT")) || SAID.load(Relaxed) != bits) && SAID.swap(bits, Relaxed) != bits {
        let curve = if super::mip_bias::uses_nvidia_guide() { "nvidia" } else { "soft" };
        tracing::info!("PC renderer: {most:+.3} is added to the level of most textures (part of the output that is drawn: {part:?}, marked curve: {curve})");
    }
    added(wanted, part, own, second)
}

/// Whether it reads a picture to be looked at. (Not where it compares, or takes the least or greatest, or reads one level alone: those are for
/// calculations. The filter alone says that it compares; how it would is there in others too, unused.)
fn looks(d: &D3D12_SAMPLER_DESC) -> bool {
    d.Filter.0 >> 7 == 0 && d.MinLOD < d.MaxLOD
}

/// With `bias` added to the level it reads, if it [`looks`] and mixes texels. (From Darner's `mip_bias.rs`, GPL-3.0-or-later.)
fn moved(mut d: D3D12_SAMPLER_DESC, bias: f32) -> D3D12_SAMPLER_DESC {
    if bias != 0.0 && looks(&d) && d.Filter.0 & 0x54 != 0 {
        d.MipLODBias = (d.MipLODBias + bias).clamp(D3D12_MIP_LOD_BIAS_MIN, D3D12_MIP_LOD_BIAS_MAX);
    }
    d
}

/// The engine's description as the PC has it. Its words: flags; how it mixes texels when it magnifies and when it shrinks (0 not, 1 four of them,
/// 2 and 3 the same with several samples), levels (0: there is only the first, 1 not, 2 two of them) and depth; what it makes of the texels (0 their mix,
/// 1 the least, 2 the greatest); how it goes on past the edges, three words; the least and the greatest level and what is added to it (decimals);
/// another such; samples; two words on those; the comparison; the colour past the edges, four words; the rest is the console's.
fn plain(w: &[u32; 27]) -> D3D12_SAMPLER_DESC {
    const COMPARES: std::ops::RangeInclusive<u32> = 2..=7;
    let number = |i: usize| f32::from_bits(w[i]);
    let mixes = |f: u32| u32::from(f == 1 || f == 3);
    let several = w[1] >= 2 || w[2] >= 2;
    // (There the instruction says that it compares, and the sampler only how. Here a sampler that compares is another one.)
    let makes = match w[5] {
        1 => 2,
        2 => 3,
        _ => u32::from(COMPARES.contains(&w[16])),
    };
    let filter = if several { 0x55 } else { mixes(w[2]) << 4 | mixes(w[1]) << 2 | u32::from(w[3] == 2) };
    let past = |i: usize| D3D12_TEXTURE_ADDRESS_MODE(w[i] as i32);
    D3D12_SAMPLER_DESC {
        Filter: D3D12_FILTER((makes << 7 | filter) as i32),
        AddressU: past(6),
        AddressV: past(7),
        AddressW: past(8),
        MipLODBias: number(11),
        MaxAnisotropy: if several { w[13].clamp(1, 16) } else { 1 },
        ComparisonFunc: D3D12_COMPARISON_FUNC(w[16].max(1) as i32),
        BorderColor: [17, 18, 19, 20].map(number),
        MinLOD: number(9),
        MaxLOD: number(if w[3] == 0 { 9 } else { 10 }),
    }
}

/// The picture setting of every game on the PC: surfaces seen at a slant are read with up to `texels` samples, by those that [look][looks].
fn sharpened(mut d: D3D12_SAMPLER_DESC, (texels, all): (u32, bool)) -> D3D12_SAMPLER_DESC {
    let filter = d.Filter.0;
    let (several, two_levels) = (filter & 0x40 != 0, filter & 0x15 == 0x15);
    if texels >= 2 && looks(&d) && (several || two_levels && all) {
        d.Filter = D3D12_FILTER_ANISOTROPIC;
        d.MaxAnisotropy = d.MaxAnisotropy.max(texels).min(16);
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    fn described(filters: [u32; 3], makes: u32, compares: u32) -> [u32; 27] {
        let mut w = [0; 27];
        w[1..4].copy_from_slice(&filters);
        (w[5], w[16]) = (makes, compares);
        w[6..9].copy_from_slice(&[1, 2, 3]);
        (w[9], w[10], w[11], w[13]) = (0, 8f32.to_bits(), (-0.5f32).to_bits(), 1);
        w[17..21].copy_from_slice(&[1f32, 0.5, 0.25, 1.0].map(f32::to_bits));
        w
    }

    #[test]
    fn a_sampler_is_the_same_on_the_pc() {
        let filter = |filters, makes, compares| plain(&described(filters, makes, compares)).Filter;
        assert_eq!(filter([0, 0, 1], 0, 0), D3D12_FILTER_MIN_MAG_MIP_POINT);
        assert_eq!(filter([1, 1, 2], 0, 0), D3D12_FILTER_MIN_MAG_MIP_LINEAR);
        assert_eq!(filter([1, 0, 1], 0, 0), D3D12_FILTER_MIN_POINT_MAG_LINEAR_MIP_POINT);
        assert_eq!(filter([1, 1, 1], 0, 4), D3D12_FILTER_COMPARISON_MIN_MAG_LINEAR_MIP_POINT);
        assert_eq!(filter([1, 1, 1], 0, 8), D3D12_FILTER_MIN_MAG_LINEAR_MIP_POINT, "always is no comparison");
        assert_eq!(filter([1, 1, 2], 1, 0), D3D12_FILTER_MINIMUM_MIN_MAG_MIP_LINEAR);
        assert_eq!(filter([0, 0, 1], 2, 0), D3D12_FILTER_MAXIMUM_MIN_MAG_MIP_POINT);
        assert_eq!(filter([3, 3, 2], 0, 0), D3D12_FILTER_ANISOTROPIC);
        let d = plain(&described([3, 3, 2], 0, 0));
        assert_eq!((d.AddressU.0, d.AddressV.0, d.AddressW.0, d.MaxAnisotropy, d.ComparisonFunc.0), (1, 2, 3, 1, 1));
        assert_eq!((d.MipLODBias, d.MinLOD, d.MaxLOD, d.BorderColor), (-0.5, 0.0, 8.0, [1.0, 0.5, 0.25, 1.0]));
        assert_eq!(plain(&described([1, 1, 0], 0, 0)).MaxLOD, 0.0, "only the first level");
    }

    #[test]
    fn slanted_surfaces_are_read_with_more_texels() {
        let of = |filters, makes, compares, finer| {
            let d = sharpened(plain(&described(filters, makes, compares)), finer);
            (d.Filter, d.MaxAnisotropy)
        };
        assert_eq!(of([3, 3, 2], 0, 0, (16, false)), (D3D12_FILTER_ANISOTROPIC, 16));
        assert!(in_programs(16, true) && !in_programs(16, false));
        assert!([0, 8].iter().all(|&texels| !in_programs(texels, true)), "the engine's own, or no lasting place");
        assert_eq!(of([3, 3, 2], 0, 0, (0, false)), (D3D12_FILTER_ANISOTROPIC, 1));
        assert_eq!(of([1, 1, 2], 0, 0, (16, false)), (D3D12_FILTER_MIN_MAG_MIP_LINEAR, 1));
        assert_eq!(of([1, 1, 2], 0, 0, (8, true)), (D3D12_FILTER_ANISOTROPIC, 8));
        assert_eq!(of([1, 1, 2], 0, 4, (8, true)), (D3D12_FILTER_COMPARISON_MIN_MAG_MIP_LINEAR, 1));
        assert_eq!(of([3, 3, 2], 2, 0, (8, true)), (D3D12_FILTER_MAXIMUM_ANISOTROPIC, 1));
        assert_eq!(of([3, 3, 0], 0, 0, (8, true)), (D3D12_FILTER_ANISOTROPIC, 1), "one level");
    }

    #[test]
    fn v7_explicit_anisotropy_promotes_repeating_materials() {
        let regular = described([1, 1, 2], 0, 0);
        let authored = described([3, 3, 2], 0, 0);
        let requested = Anisotropy::requested(None, Some("1"), None);
        let baseline = Anisotropy::requested(None, None, None);
        let off = Anisotropy::requested(None, Some("0"), None);
        let lower = Anisotropy::requested(Some("8"), Some("1"), None);
        for (words, setting, filter, samples) in [
            (regular, requested, D3D12_FILTER_ANISOTROPIC, 16),
            (authored, requested, D3D12_FILTER_ANISOTROPIC, 16),
            (regular, lower, D3D12_FILTER_ANISOTROPIC, 8),
            (regular, baseline, D3D12_FILTER_MIN_MAG_MIP_LINEAR, 1),
            (authored, baseline, D3D12_FILTER_ANISOTROPIC, 16),
            (regular, off, D3D12_FILTER_MIN_MAG_MIP_LINEAR, 1),
            (authored, off, D3D12_FILTER_ANISOTROPIC, 1),
        ] {
            let actual = setting.apply(&words);
            let original = plain(&words);
            assert_eq!((actual.Filter, actual.MaxAnisotropy), (filter, samples));
            assert_eq!((actual.AddressU, actual.AddressV, actual.AddressW), (original.AddressU, original.AddressV, original.AddressW));
            assert_eq!((actual.MinLOD, actual.MaxLOD, actual.MipLODBias), (original.MinLOD, original.MaxLOD, original.MipLODBias));
        }
    }

    #[test]
    fn v7_explicit_anisotropy_preserves_ineligible_title_samplers() {
        let requested = Anisotropy::requested(None, Some("1"), None);
        let regular = described([1, 1, 2], 0, 0);
        for (word, changed) in [(1, 23), (4, 1), (5, 1), (6, 3), (7, 4), (8, 9), (10, 0), (10, f32::INFINITY.to_bits()), (16, 4), (16, 99)] {
            let mut words = regular;
            words[word] = changed;
            let actual = requested.apply(&words);
            let original = plain(&words);
            assert_eq!((actual.Filter, actual.MaxAnisotropy), (original.Filter, original.MaxAnisotropy), "word {word} = {changed}");
        }
        for filters in [[0, 0, 2], [1, 1, 0], [1, 1, 1], [2, 2, 2]] {
            let words = described(filters, 0, 0);
            let actual = requested.apply(&words);
            let original = plain(&words);
            assert_eq!((actual.Filter, actual.MaxAnisotropy), (original.Filter, original.MaxAnisotropy), "{filters:?}");
        }
    }

    #[test]
    fn surfaces_are_read_finer_or_coarser() {
        let of = |filters, makes, compares, by| moved(plain(&described(filters, makes, compares)), by).MipLODBias;
        assert_eq!(of([1, 1, 2], 0, 0, -1.0), -1.5, "on top of the engine's own");
        assert_eq!(of([3, 3, 2], 0, 0, -20.0), D3D12_MIP_LOD_BIAS_MIN);
        for kept in [of([1, 1, 2], 0, 4, -1.0), of([1, 1, 2], 1, 0, -1.0), of([1, 1, 0], 0, 0, -1.0), of([0, 0, 2], 0, 0, -1.0), of([1, 1, 2], 0, 0, 0.0)] {
            assert_eq!(kept, -0.5);
        }
    }

    #[test]
    fn a_record_says_which_sampler_it_is() {
        let all = Samplers { numbers: Numbers::new(2), finer: Anisotropy::requested(None, None, None), bias: |_, _| 0.0 };
        let (a, b) = (described([1, 1, 2], 0, 0), described([0, 0, 1], 0, 0));
        let (first, second) = (all.record(&a).unwrap(), all.record(&b).unwrap());
        assert_ne!(first, second);
        assert_eq!(all.record(&a), Some(first));
        let d = all.read(&second).unwrap();
        assert_eq!((d.Filter, d.MaxLOD), (D3D12_FILTER_MIN_MAG_MIP_POINT, 8.0));
        assert!(all.record(&described([3, 3, 2], 0, 0)).is_none(), "there is no room");
        // The same record says something else when more is to be added.
        let finer = Samplers { bias: |own, second| own + second - 1.0, ..all };
        assert_eq!(finer.read(&first).unwrap().MipLODBias, -2.0);
        let all = finer;
        assert!(all.read(&[0; 4]).is_none() && all.read(&[TAG, 7, 0, 0]).is_none());
    }

    #[test]
    fn v7_aniso_all_promotes_clamped_visual_samplers_but_skips_border_and_non_visual_samplers() {
        let all = Anisotropy::requested_with_scope(None, Some("1"), Some("1"), Some("all"));
        let mut clamped_trilinear = described([1, 1, 2], 0, 0);
        clamped_trilinear[6] = 3; // AddressU = CLAMP
        clamped_trilinear[7] = 3; // AddressV = CLAMP
        let d = all.apply(&clamped_trilinear);
        assert_eq!((d.Filter, d.MaxAnisotropy), (D3D12_FILTER_ANISOTROPIC, 16));
        // Border-addressed masks (AddressU/V == 4) stay untouched to avoid wasting post-process/shadow bandwidth.
        let mut border_trilinear = described([1, 1, 2], 0, 0);
        border_trilinear[6] = 4; // AddressU = BORDER
        border_trilinear[7] = 4; // AddressV = BORDER
        let border_orig = plain(&border_trilinear);
        let border_got = all.apply(&border_trilinear);
        assert_eq!((border_got.Filter, border_got.MaxAnisotropy), (border_orig.Filter, border_orig.MaxAnisotropy));
        // Comparison, min/max, point, and single-mip samplers remain untouched even under LARP_ANISO_SCOPE=all.
        for bad in [described([1, 1, 2], 0, 4), described([1, 1, 2], 1, 0), described([0, 0, 2], 0, 0), described([1, 1, 0], 0, 0)] {
            let orig = plain(&bad);
            let got = all.apply(&bad);
            assert_eq!((got.Filter, got.MaxAnisotropy), (orig.Filter, orig.MaxAnisotropy));
        }
    }

    #[test]
    fn wave_d29_smart_aniso_scope_classification() {
        // Default LARP_ANISO_ALL=1 resolves to `smart` mode when LARP_ANISO_SCOPE is unset.
        let smart = Anisotropy::requested(None, None, Some("1"));
        assert_eq!(smart.scope, AnisoScope::Smart);

        // 1. Repeating world/road/decal/material samplers (WRAP=1, MIRROR=2, MIRROR_ONCE=5 on U or V) -> 16x AF.
        for (u, v) in [(1, 1), (1, 3), (3, 2), (5, 3)] {
            let mut w = described([1, 1, 2], 0, 0);
            w[6] = u;
            w[7] = v;
            let (d, class) = smart.apply_classified(&w);
            assert_eq!((d.Filter, d.MaxAnisotropy, class), (D3D12_FILTER_ANISOTROPIC, 16, AnisoClass::World16x));
        }

        // 2. Explicit title anisotropic sampler (Filter == 0x55 / D3D12_FILTER_ANISOTROPIC), even clamped -> 16x AF.
        let mut explicit_aniso = described([3, 3, 2], 0, 0);
        explicit_aniso[6] = 3;
        explicit_aniso[7] = 3;
        let (d, class) = smart.apply_classified(&explicit_aniso);
        assert_eq!((d.Filter, d.MaxAnisotropy, class), (D3D12_FILTER_ANISOTROPIC, 16, AnisoClass::World16x));

        // 3. Non-repeating clamped secondary visual samplers (CLAMP=3 & CLAMP=3, mipmapped linear) -> capped to 8x AF.
        let mut clamped = described([1, 1, 2], 0, 0);
        clamped[6] = 3;
        clamped[7] = 3;
        let (d, class) = smart.apply_classified(&clamped);
        assert_eq!((d.Filter, d.MaxAnisotropy, class), (D3D12_FILTER_ANISOTROPIC, 8, AnisoClass::Clamped8x));

        // 4. Single-mip (MaxLOD <= MinLOD + 0.5), point, comparison, min/max, and BORDER(4) samplers -> 100% untouched.
        let mut narrow_lod = described([1, 1, 2], 0, 0);
        narrow_lod[10] = 0.5f32.to_bits(); // MaxLOD = 0.5 == MinLOD + 0.5
        let mut border = described([1, 1, 2], 0, 0);
        border[6] = 4;
        border[7] = 1;
        for bad in [
            narrow_lod,
            border,
            described([1, 1, 0], 0, 0),
            described([0, 0, 2], 0, 0),
            described([1, 1, 2], 0, 4),
            described([1, 1, 2], 1, 0),
        ] {
            let orig = plain(&bad);
            let (got, class) = smart.apply_classified(&bad);
            assert_eq!((got.Filter, got.MaxAnisotropy, class), (orig.Filter, orig.MaxAnisotropy, AnisoClass::Untouched));
        }

        // 5. LARP_ANISO_SCOPE=all promotes clamped mipmapped to 16x AF.
        let all = Anisotropy::requested_with_scope(None, None, Some("1"), Some("all"));
        assert_eq!(all.scope, AnisoScope::AllVisual);
        assert_eq!(all.apply(&clamped).MaxAnisotropy, 16);

        // 6. LARP_ANISO_SCOPE=off and LARP_ANISO_ALL=0 disable dynamic promotion.
        for off_mode in [
            Anisotropy::requested_with_scope(None, None, Some("1"), Some("off")),
            Anisotropy::requested(None, None, Some("0")),
        ] {
            assert_eq!(off_mode.scope, AnisoScope::Off);
            let wrap = described([1, 1, 2], 0, 0);
            assert_eq!(off_mode.apply(&wrap).Filter, D3D12_FILTER_MIN_MAG_MIP_LINEAR);
            assert_eq!(off_mode.apply(&clamped).Filter, D3D12_FILTER_MIN_MAG_MIP_LINEAR);
        }
    }
}
