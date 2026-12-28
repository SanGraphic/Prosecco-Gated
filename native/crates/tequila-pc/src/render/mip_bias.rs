//! What is added to the level at which surfaces are read (`LARP_MIP_BIAS`): the scene has fewer pixels than the screen under an upscaler, and textures
//! would be read a level too coarse for it. From Tequila's `mip_bias.rs` and `sampler.rs`, in part after larp-more-better v0.7.0 (GPL-3.0-or-later).
//!
//! The engine has marked some of its samplers for its own upscaler with a second number below nought. That is made softer, whatever the mode, and
//! nothing comes on top of it but a number the player chose.
use std::sync::OnceLock;

use larp_game::settings::{MIP_AUTO, MIP_AUTO_SOFT, MIP_STABLE};

/// `LARP_TEXTURE_BIAS=nvidia`: the marked ones go by the numbers of NVIDIA's guide.
/// `LARP_PC_TEXTURE_BIAS=soft|plain|off|0`: overrides the launcher's `LARP_TEXTURE_BIAS=nvidia` to use
/// the softer `log2(render_ratio)` curve (eliminating grazing-angle road/fence shimmer while keeping
/// full `MIP_STABLE` sharpness on unmarked samplers).
fn parse_nvidia_mode(override_var: Option<&str>, base_var: Option<&str>) -> bool {
    if let Some(v) = override_var.map(str::trim).filter(|v| !v.is_empty()) {
        if matches!(v.to_ascii_lowercase().as_str(), "soft" | "plain" | "off" | "0" | "false" | "no") {
            return false;
        }
        if matches!(v.to_ascii_lowercase().as_str(), "nvidia" | "1" | "on" | "true" | "yes") {
            return true;
        }
    }
    base_var.is_some_and(|v| v.trim().eq_ignore_ascii_case("nvidia"))
}

pub(super) fn uses_nvidia_guide() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        parse_nvidia_mode(std::env::var("LARP_PC_TEXTURE_BIAS").ok().as_deref(), std::env::var("LARP_TEXTURE_BIAS").ok().as_deref())
    })
}

fn nvidia() -> bool {
    uses_nvidia_guide()
}

/// `wanted`: the player's levels or mode, nought for the engine's own; `part`: how much of the output's width is drawn for an upscaler of ours; `own` and
/// `second`: the sampler's two numbers.
pub(super) fn added(wanted: f32, part: Option<f32>, own: f32, second: f32) -> f32 {
    if wanted == 0.0 {
        return 0.0;
    }
    let second = if second.is_finite() { second.clamp(-2.0, 31.0 / 16.0) } else { 0.0 };
    let part = part.filter(|p| p.is_finite() && *p > 0.0);
    let level = |own: f32| match f64::from(wanted) {
        // (NVIDIA's guide for DLSS wants one level more on top.)
        MIP_AUTO => part.map_or(0.0, |p| p.log2() - 1.0),
        MIP_AUTO_SOFT => part.map_or(0.0, f32::log2),
        // (Only where the engine has not asked for finer ones already.)
        MIP_STABLE => part.filter(|&p| p < 1.0 && own >= 0.0).map_or(0.0, f32::log2),
        larp_game::settings::MIP_ZERO => 0.0,
        _ => wanted,
    };
    let mode = [MIP_AUTO, MIP_AUTO_SOFT, MIP_STABLE].contains(&f64::from(wanted));
    match (second < 0.0, mode) {
        (true, true) => softer(second, part, nvidia()),
        (true, false) => softer(second, part, nvidia()) + level(own),
        (false, true) => second + level(own + second),
        (false, false) => second + level(own),
    }
}

/// The engine's mark, which is log2 of the part less one, at least -2.
fn softer(second: f32, part: Option<f32>, nvidia: bool) -> f32 {
    let part = part.filter(|&p| p > 0.2);
    let by = if nvidia {
        // The guide's within 0.05, less and less of it towards the full size.
        let part = part.unwrap_or_else(|| 2f32.powf((second + 1.0).min(0.0)));
        if part >= 0.99 {
            1.0
        } else {
            let coarser = part.log2();
            let wants = coarser - ((0.99 - part) / (0.99 - 0.85)).clamp(0.0, 1.0) * 0.95;
            (wants - (coarser - 1.0).clamp(-2.0, 0.0)).clamp(-1.0, 1.0)
        }
    } else {
        let coarser = part.filter(|&p| p <= 1.0).map_or((-(second + 1.0)).max(0.0), |p| -p.log2());
        let by = if coarser <= 1.0 { coarser } else { 1.0 + (coarser - 1.0) * (0.25 / 0.585) };
        ((by * 100.0).round() / 100.0).max(0.58)
    };
    (second + by).clamp(-3.0, 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const STABLE: f32 = MIP_STABLE as f32;

    #[test]
    fn zero_offset_keeps_the_secondary_bias_and_off_skips_it() {
        assert_eq!(added(larp_game::settings::MIP_ZERO as f32, None, 0.0, 0.5), 0.5);
        assert_eq!(added(0.0, None, 0.0, 0.5), 0.0);
    }

    #[test]
    fn a_mode_follows_what_is_drawn_and_never_asks_twice() {
        let [auto, soft] = [MIP_AUTO as f32, MIP_AUTO_SOFT as f32];
        let near = |a: f32, b: f32| assert!((a - b).abs() < 1e-3, "{a} {b}");
        near(added(auto, Some(2.0 / 3.0), 0.0, 0.0), -1.585);
        near(added(soft, Some(0.5), -1.0, 0.0), -1.0);
        near(added(STABLE, Some(2.0 / 3.0), 0.0, 0.0), -0.585);
        near(added(STABLE, Some(0.5), 0.25, 0.0), -1.0);
        for (part, own) in [(Some(0.5), -0.25), (Some(1.0), 0.0), (Some(1.5), 0.0), (None, 0.0)] {
            assert_eq!(added(STABLE, part, own, 0.0), 0.0);
        }
        assert_eq!([added(auto, None, 0.0, 0.0), added(-1.5, None, 0.0, 0.0), added(0.5, Some(0.5), 0.0, 0.0), added(0.0, Some(0.5), 0.0, -2.0)], [0.0, -1.5, 0.5, 0.0]);
        assert_eq!(added(STABLE, None, 0.25, 0.5), 0.5);
    }

    /// The numbers of Tequila's own test.
    #[test]
    fn what_the_engine_marked_is_made_softer() {
        for (part, second, plain, guide) in
            [(1.0, -1.0, -0.42, 0.0), (2.0 / 3.0, -1.585, -1.005, -1.535), (0.5, -2.0, -1.0, -1.95), (1.0 / 3.0, -2.0, -0.75, -2.534_962_4), (0.5, -0.5, 0.0, -0.45)]
        {
            let is = [false, true].map(|nvidia| softer(second, Some(part), nvidia));
            assert!((is[0] - plain).abs() < 1e-3 && (is[1] - guide).abs() < 1e-3, "{part} {second}: {is:?}");
        }
        if !nvidia() {
            assert!((added(STABLE, Some(0.5), 0.0, -2.0) + 1.0).abs() < 1e-5 && (added(0.5, Some(0.5), 0.0, -2.0) + 0.5).abs() < 1e-5);
        }
    }

    #[test]
    fn pc_texture_bias_override_selects_soft_curve_without_breaking_nvidia_default() {
        assert!(parse_nvidia_mode(None, Some("nvidia")));
        assert!(!parse_nvidia_mode(None, None));
        assert!(!parse_nvidia_mode(Some("soft"), Some("nvidia")));
        assert!(!parse_nvidia_mode(Some("plain"), Some("nvidia")));
        assert!(!parse_nvidia_mode(Some("0"), Some("nvidia")));
        assert!(parse_nvidia_mode(Some("nvidia"), Some("soft")));
        // At DLSS Balanced (0.58), soft lands near log2(0.58) = -0.786 instead of NVIDIA guide's -1.535.
        let soft_balanced = softer(-1.585, Some(0.58), false);
        let nv_balanced = softer(-1.585, Some(0.58), true);
        assert!((soft_balanced - (-0.795)).abs() < 0.02, "soft_balanced={soft_balanced}");
        assert!((nv_balanced - (-1.535)).abs() < 0.02, "nv_balanced={nv_balanced}");
    }
}
