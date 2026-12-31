//! Calibrated pre-Apply VRAM delta estimator for F10 and runtime settings UI.
//!
//! All figures are in MiB and aligned 1:1 with `crates/larp-gpu/src/vram.rs`
//! and `launcher/src/fits.ts`, scaled against output render resolution and
//! calibrated to live RTX 4050 6 GB Series S measurements.

const BASE_SERIES_S_1080P_MIB: i32 = 5650;
const REF_OUTPUT_MP: f64 = 2.0736; // 1920 * 1080 / 1e6
const REF_INTERNAL_MP: f64 = 0.9216; // 1280 * 720 / 1e6

/// Kill-switch: `PROSECCO_VRAM_DELTAS=0` disables inline VRAM delta badges.
pub(crate) fn enabled() -> bool {
    std::env::var_os("PROSECCO_VRAM_DELTAS").as_deref() != Some(std::ffi::OsStr::new("0"))
}

/// Canonical Series S baseline choice string when a setting is at `"default"`.
pub(crate) fn default_baseline(key: &str) -> &'static str {
    match key {
        "upscaler" => "dlss",
        "upscaler_mode" => "quality",
        "texture_detail" => "full",
        "global_illumination_quality"
        | "bounced_light_detail"
        | "reflection_quality"
        | "volumetrics_quality"
        | "volumetrics_raymarch_quality"
        | "scattering_volume_quality"
        | "ambient_lighting_quality"
        | "hair_quality"
        | "terrain_shadow_quality"
        | "water_reflection_quality"
        | "water_refraction_quality"
        | "directional_shadow_quality"
        | "local_shadow_quality"
        | "shadow_soft_shadows"
        | "subsurface_scatter_quality"
        | "water_quality"
        | "water_lighting_quality"
        | "mirror_quality"
        | "texture_streaming_quality" => "medium",
        "rt_local_shadows"
        | "rt_directional_shadows"
        | "volumetrics_lighting_quality"
        | "particle_lighting_quality"
        | "terrain_quality"
        | "shadow_alpha_shadow_quality"
        | "shadow_grass_shadows" => "low",
        "bvh_quality" => "high",
        "ssro_sample_count" => "2",
        "decoration_resolution_shift" | "taa" => "1",
        "frame_generator" => "dlss",
        "neural_rendering_scale" | "draw_scale" | "crowd_density" | "traffic_density" => "100%",
        "resolution" => "1920x1080",
        "sun_shadow_resolution" => "1280",
        "cloud_shadows" => "512",
        "wake_distance" => "128m",
        _ => "off",
    }
}

/// Whether `key` has a calibrated VRAM footprint estimate.
pub(crate) fn is_tracked(key: &str) -> bool {
    TRACKED_KEYS.contains(&key)
}

const TRACKED_KEYS: &[&str] = &[
    "resolution",
    "output_resolution",
    "upscaler",
    "upscaler_mode",
    "texture_detail",
    "global_illumination_quality",
    "bounced_light_detail",
    "sun_shadow_resolution",
    "cloud_shadows",
    "full_res_reflections",
    "wake_distance",
    "ambient_lighting_quality",
    "hair_quality",
    "particle_lighting_quality",
    "scattering_volume_quality",
    "volumetrics_raymarch_quality",
    "terrain_quality",
    "terrain_shadow_quality",
    "water_reflection_quality",
    "water_refraction_quality",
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
    "frame_generation",
    "frame_generator",
    "ray_reconstruction",
    "neural_rendering",
    "neural_rendering_scale",
    "frame_warp",
    "draw_scale",
    "crowd_density",
    "traffic_density",
    "hdr",
    "taa",
    "vrs_enabled",
    "map_msaa",
];

/// Returns the signed MiB delta when switching `key` from `from_value` to `to_value`
/// at `resolution`, or `None` if `key` does not meaningfully affect VRAM.
pub(crate) fn delta_mib(key: &str, from_value: &str, to_value: &str, resolution: [u32; 2]) -> Option<i32> {
    let from = cost_mib(key, from_value, resolution)?;
    let to = cost_mib(key, to_value, resolution)?;
    Some(to - from)
}

/// Formats a signed MiB delta cleanly (`"-130 MB"`, `"+85 MB"`, `"0 MB"`).
pub(crate) fn format_delta(delta_mib: i32) -> String {
    if delta_mib > 0 {
        format!("+{delta_mib} MB")
    } else if delta_mib < 0 {
        format!("{delta_mib} MB")
    } else {
        "0 MB".into()
    }
}

/// Estimates total local VRAM demand in MiB at `resolution` given a key lookup
/// closure (returning `None` or `"default"` for Series S baseline values).
pub(crate) fn estimated_total_mib(resolution: [u32; 2], lookup: impl Fn(&str) -> Option<String>) -> u32 {
    let res = normalize_resolution(resolution);
    let res_text = format!("{}x{}", res[0], res[1]);
    let mut total = BASE_SERIES_S_1080P_MIB;
    total += delta_mib("resolution", "1920x1080", &res_text, res).unwrap_or(0);

    let fg_val = lookup("frame_generation");
    let fg_active = fg_val.as_deref().is_some_and(|v| {
        let n = strip_wrapper(v);
        n.eq_ignore_ascii_case("2x") || n.eq_ignore_ascii_case("3x") || n.eq_ignore_ascii_case("4x")
    });
    let nr_val = lookup("neural_rendering");
    let nr_active = nr_val.as_deref().is_some_and(|v| strip_wrapper(v).eq_ignore_ascii_case("on"));

    for &key in TRACKED_KEYS {
        if matches!(key, "resolution" | "output_resolution" | "neural_rendering" | "neural_rendering_scale") {
            continue;
        }
        if key == "frame_generator" && !fg_active {
            continue;
        }
        if let Some(val) = lookup(key) {
            total += delta_mib(key, "default", &val, res).unwrap_or(0);
        }
    }

    if nr_active {
        let scale = lookup("neural_rendering_scale").unwrap_or_else(|| "100%".into());
        total += cost_mib("neural_rendering_scale", &scale, res).unwrap_or(0);
    }

    total.max(512) as u32
}

fn normalize_resolution(res: [u32; 2]) -> [u32; 2] {
    if res[0] > 0 && res[1] > 0 { res } else { [1920, 1080] }
}

fn strip_wrapper(raw: &str) -> &str {
    let s = raw.trim();
    if let Some(inner) = s.strip_prefix("title (").and_then(|v| v.strip_suffix(')')) {
        return inner.trim();
    }
    if let Some(inner) = s.strip_prefix("default (").and_then(|v| v.strip_suffix(')')) {
        return inner.trim();
    }
    if let Some(inner) = s.strip_prefix("Auto (").and_then(|v| v.strip_suffix(')')) {
        return inner.trim();
    }
    s
}

fn is_default_token(v: &str) -> bool {
    v.is_empty() || v.eq_ignore_ascii_case("default") || v.eq_ignore_ascii_case("title")
}

fn parse_resolution(raw: &str, fallback: [u32; 2]) -> Option<[u32; 2]> {
    let s = strip_wrapper(raw);
    if is_default_token(s) {
        return Some(normalize_resolution(fallback));
    }
    let (w, h) = s.split_once('x').or_else(|| s.split_once('X')).or_else(|| s.split_once('×'))?;
    let w = w.trim().parse::<u32>().ok()?;
    let h = h.trim().parse::<u32>().ok()?;
    (w > 0 && h > 0).then_some([w, h])
}

fn parse_percent(raw: &str, default_ratio: f64) -> Option<f64> {
    let s = strip_wrapper(raw);
    if is_default_token(s) {
        return Some(default_ratio);
    }
    if let Some(p) = s.strip_suffix('%') {
        let v = p.trim().parse::<f64>().ok()?;
        return v.is_finite().then_some(v / 100.0);
    }
    let v = s.parse::<f64>().ok()?;
    v.is_finite().then_some(if v > 5.0 { v / 100.0 } else { v })
}

fn quality_tier(raw: &str, default_tier: &str) -> Option<usize> {
    let s = strip_wrapper(raw);
    let eff = if is_default_token(s) { default_tier } else { s };
    if eff.eq_ignore_ascii_case("low") {
        Some(0)
    } else if eff.eq_ignore_ascii_case("medium") {
        Some(1)
    } else if eff.eq_ignore_ascii_case("high") {
        Some(2)
    } else if eff.eq_ignore_ascii_case("ultra") {
        Some(3)
    } else {
        None
    }
}

fn switch_on(raw: &str, default_on: bool) -> Option<bool> {
    let s = strip_wrapper(raw);
    if is_default_token(s) {
        Some(default_on)
    } else if s.eq_ignore_ascii_case("on") || s.eq_ignore_ascii_case("true") || s == "1" {
        Some(true)
    } else if s.eq_ignore_ascii_case("off") || s.eq_ignore_ascii_case("false") || s == "0" {
        Some(false)
    } else {
        None
    }
}

fn cost_mib(key: &str, raw_value: &str, resolution: [u32; 2]) -> Option<i32> {
    let res = normalize_resolution(resolution);
    let out_mp = f64::from(res[0]) * f64::from(res[1]) / 1_000_000.0;
    let res_scale = (out_mp / REF_OUTPUT_MP).sqrt().clamp(0.65, 1.85);
    let extra = ((out_mp - REF_OUTPUT_MP) * 45.0).round().max(0.0) as i32;
    let val = strip_wrapper(raw_value);
    let eff = if is_default_token(val) { default_baseline(key) } else { val };

    match key {
        "resolution" | "output_resolution" => {
            let [w, h] = parse_resolution(raw_value, res)?;
            let mp = f64::from(w) * f64::from(h) / 1_000_000.0;
            let output = ((mp - REF_OUTPUT_MP) * 105.0).round().clamp(-120.0, 2000.0) as i32;
            let internal = ((mp * (4.0 / 9.0) - REF_INTERNAL_MP) * 260.0).round().clamp(-180.0, 3000.0) as i32;
            Some(output + internal)
        }
        "upscaler_mode" => {
            let scale = if eff.eq_ignore_ascii_case("auto") || eff.eq_ignore_ascii_case("quality") {
                2.0 / 3.0
            } else if eff.eq_ignore_ascii_case("native") {
                1.0
            } else if eff.eq_ignore_ascii_case("ultra quality") {
                0.77
            } else if eff.eq_ignore_ascii_case("balanced") {
                0.58
            } else if eff.eq_ignore_ascii_case("performance") {
                0.5
            } else if eff.eq_ignore_ascii_case("ultra performance") {
                1.0 / 3.0
            } else {
                return None;
            };
            Some(((out_mp * scale * scale - REF_INTERNAL_MP) * 260.0).round().clamp(-180.0, 3000.0) as i32)
        }
        "upscaler" => {
            let base = if eff.eq_ignore_ascii_case("dlss") {
                35.0
            } else if eff.eq_ignore_ascii_case("xess") {
                30.0
            } else if eff.eq_ignore_ascii_case("fsr") {
                20.0
            } else if eff.eq_ignore_ascii_case("off")
                || eff.eq_ignore_ascii_case("taau")
                || eff.eq_ignore_ascii_case("game default (taau)")
            {
                0.0
            } else {
                return None;
            };
            Some((base * res_scale).round() as i32)
        }
        "texture_detail" => {
            if eff.eq_ignore_ascii_case("full") {
                Some(0)
            } else if eff.eq_ignore_ascii_case("1 level down") || eff.eq_ignore_ascii_case("half") {
                Some(-150)
            } else if eff.eq_ignore_ascii_case("2 levels down") || eff.eq_ignore_ascii_case("quarter") {
                Some(-250)
            } else {
                None
            }
        }
        "global_illumination_quality" => {
            let t = quality_tier(raw_value, "medium")?;
            let base = [120.0, 195.0, 280.0, 380.0][t];
            Some((base * res_scale).round() as i32)
        }
        "bounced_light_detail" => {
            let t = quality_tier(raw_value, "medium")?;
            let base = [40.0, 75.0, 120.0, 175.0][t];
            Some((base * res_scale).round() as i32)
        }
        "sun_shadow_resolution" => match eff {
            "1280" => Some(96),
            "1536" => Some(130),
            "2048" => Some(226),
            "4096" => Some(386),
            _ => None,
        },
        "cloud_shadows" => match eff {
            "512" | "low" => Some(8),
            "768" | "medium" => Some(18),
            "1536" | "high" => Some(52),
            "2048" | "ultra" => Some(88),
            _ => None,
        },
        "full_res_reflections" => {
            let on = switch_on(raw_value, false)?;
            Some(if on { (115.0 * res_scale).round() as i32 } else { 0 })
        }
        "wake_distance" => match eff {
            "128m" => Some(0),
            "192m" => Some(18),
            "256m" => Some(42),
            "256m ultra" => Some(48),
            _ => None,
        },
        "ambient_lighting_quality" => {
            let t = quality_tier(raw_value, "medium")?;
            let base = [15.0, 35.0, 60.0, 95.0][t];
            Some((base * res_scale).round() as i32)
        }
        "hair_quality" => {
            let t = quality_tier(raw_value, "medium")?;
            Some([20, 45, 85, 140][t])
        }
        "particle_lighting_quality" => {
            let t = quality_tier(raw_value, "low")?;
            let base = [10.0, 25.0, 45.0, 75.0][t];
            Some((base * res_scale).round() as i32)
        }
        "scattering_volume_quality" => {
            let t = quality_tier(raw_value, "medium")?;
            let base = [25.0, 50.0, 90.0, 145.0][t];
            Some((base * res_scale).round() as i32)
        }
        "volumetrics_raymarch_quality" => {
            let t = quality_tier(raw_value, "medium")?;
            let base = [30.0, 65.0, 115.0, 185.0][t];
            Some((base * res_scale).round() as i32)
        }
        "terrain_quality" => {
            let t = quality_tier(raw_value, "low")?;
            Some([35, 75, 135, 220][t])
        }
        "terrain_shadow_quality" => {
            let t = quality_tier(raw_value, "medium")?;
            Some([15, 35, 65, 110][t])
        }
        "water_reflection_quality" => {
            let t = quality_tier(raw_value, "medium")?;
            let base = [25.0, 55.0, 95.0, 155.0][t];
            Some((base * res_scale).round() as i32)
        }
        "water_refraction_quality" => {
            let t = quality_tier(raw_value, "medium")?;
            let base = [15.0, 35.0, 65.0, 105.0][t];
            Some((base * res_scale).round() as i32)
        }
        "reflection_quality" => {
            let t = quality_tier(raw_value, "medium")?;
            let base = [90.0, 150.0, 235.0, 340.0][t];
            Some((base * res_scale).round() as i32)
        }
        "rt_local_shadows" => {
            let t = quality_tier(raw_value, "low")?;
            let base = [45.0, 95.0, 165.0, 255.0][t];
            Some((base * res_scale).round() as i32)
        }
        "rt_directional_shadows" => {
            let t = quality_tier(raw_value, "low")?;
            let base = [35.0, 70.0, 125.0, 195.0][t];
            Some((base * res_scale).round() as i32)
        }
        "rt_dynamic_shadows" => {
            let on = switch_on(raw_value, false)?;
            Some(if on { (45.0 * res_scale).round() as i32 } else { 0 })
        }
        "rt_lod_light_shadows" => Some(if switch_on(raw_value, false)? { 25 } else { 0 }),
        "bvh_quality" => {
            let t = quality_tier(raw_value, "high")?;
            Some([140, 190, 242, 330][t])
        }
        "volumetrics_quality" => {
            let t = quality_tier(raw_value, "medium")?;
            let base = [55.0, 105.0, 175.0, 265.0][t];
            Some((base * res_scale).round() as i32)
        }
        "volumetrics_lighting_quality" => {
            let t = quality_tier(raw_value, "low")?;
            let base = [30.0, 65.0, 115.0, 180.0][t];
            Some((base * res_scale).round() as i32)
        }
        "volumetrics_raymarch_resolution_unclamped" => {
            let on = switch_on(raw_value, false)?;
            Some(if on { (85.0 * res_scale).round() as i32 } else { 0 })
        }
        "directional_shadow_quality" => {
            let t = quality_tier(raw_value, "medium")?;
            Some([96, 160, 290, 450][t])
        }
        "local_shadow_quality" => {
            let t = quality_tier(raw_value, "medium")?;
            Some([80, 140, 225, 340][t])
        }
        "shadow_soft_shadows" => {
            let t = quality_tier(raw_value, "medium")?;
            let base = [20.0, 45.0, 85.0, 140.0][t];
            Some((base * res_scale).round() as i32)
        }
        "shadow_alpha_shadow_quality" => {
            let t = quality_tier(raw_value, "low")?;
            Some([15, 40, 80, 135][t])
        }
        "shadow_particle_shadows" => Some(if switch_on(raw_value, false)? { 25 } else { 0 }),
        "shadow_long_shadows" => Some(if switch_on(raw_value, false)? { 35 } else { 0 }),
        "shadow_grass_shadows" => {
            let t = quality_tier(raw_value, "low")?;
            Some([10, 25, 50, 85][t])
        }
        "subsurface_scatter_quality" => {
            let t = quality_tier(raw_value, "medium")?;
            let base = [15.0, 30.0, 55.0, 90.0][t];
            Some((base * res_scale).round() as i32)
        }
        "water_quality" => {
            let t = quality_tier(raw_value, "medium")?;
            Some([35, 65, 110, 175][t])
        }
        "water_lighting_quality" => {
            let t = quality_tier(raw_value, "medium")?;
            Some([15, 35, 65, 105][t])
        }
        "mirror_quality" => {
            let t = quality_tier(raw_value, "medium")?;
            Some([30, 60, 110, 180][t])
        }
        "ssro_sample_count" => {
            let base = match eff {
                "1" => 20.0,
                "2" => 35.0,
                "4" => 60.0,
                "8" => 95.0,
                _ => return None,
            };
            Some((base * res_scale).round() as i32)
        }
        "texture_streaming_quality" => {
            let t = quality_tier(raw_value, "medium")?;
            Some([-150, 0, 180, 420][t])
        }
        "decoration_resolution_shift" => match eff {
            "0" => Some(90),
            "1" => Some(0),
            "2" => Some(-45),
            "3" => Some(-70),
            _ => None,
        },
        "frame_generation" => {
            if eff.eq_ignore_ascii_case("off") {
                Some(0)
            } else if eff.eq_ignore_ascii_case("2x") {
                Some(290 + extra)
            } else if eff.eq_ignore_ascii_case("3x") {
                Some(340 + extra)
            } else if eff.eq_ignore_ascii_case("4x") {
                Some(390 + extra)
            } else {
                None
            }
        }
        "frame_generator" => {
            if eff.eq_ignore_ascii_case("dlss") || eff.eq_ignore_ascii_case("mfg") {
                Some(0)
            } else if eff.eq_ignore_ascii_case("fsr")
                || eff.eq_ignore_ascii_case("xess")
                || eff.eq_ignore_ascii_case("xemfg")
            {
                Some(45)
            } else if eff.eq_ignore_ascii_case("anr") {
                Some(0)
            } else {
                None
            }
        }
        "ray_reconstruction" => Some(if switch_on(raw_value, false)? { 310 + extra } else { 0 }),
        "neural_rendering" => {
            let on = switch_on(raw_value, false)?;
            Some(if on { 260 + (160.0 * (out_mp / REF_OUTPUT_MP)).round() as i32 } else { 0 })
        }
        "neural_rendering_scale" => {
            let s = parse_percent(raw_value, 1.0)?.clamp(0.25, 1.0);
            Some(260 + (160.0 * (out_mp / REF_OUTPUT_MP) * s * s).round() as i32)
        }
        "frame_warp" => {
            let on = switch_on(raw_value, false)?;
            let warp_extra = ((out_mp - REF_OUTPUT_MP) * 25.0).round().max(0.0) as i32;
            Some(if on { 310 + warp_extra } else { 0 })
        }
        "draw_scale" => {
            let s = parse_percent(raw_value, 1.0)?.clamp(0.2, 1.5);
            Some(((s - 1.0) * 240.0).round() as i32)
        }
        "crowd_density" => {
            let s = parse_percent(raw_value, 1.0)?.clamp(0.0, 1.5);
            Some(((s - 1.0) * 80.0).round() as i32)
        }
        "traffic_density" => {
            let s = parse_percent(raw_value, 1.0)?.clamp(0.0, 1.5);
            Some(((s - 1.0) * 110.0).round() as i32)
        }
        "hdr" => {
            let on = switch_on(raw_value, false)?;
            Some(if on { (out_mp * 24.0).round().max(24.0) as i32 } else { 0 })
        }
        "taa" => {
            let base = match eff {
                "0" => 0.0,
                "1" => 45.0,
                "2" => 65.0,
                _ => return None,
            };
            Some((base * res_scale).round() as i32)
        }
        "vrs_enabled" => {
            let on = switch_on(raw_value, false)?;
            Some(if on { (12.0 * res_scale).round() as i32 } else { 0 })
        }
        "map_msaa" => Some(if switch_on(raw_value, false)? { 24 } else { 0 }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wave_d29_vram_delta_model_monotonic_and_calibrated() {
        let r1080 = [1920, 1080];
        let r720 = [1280, 720];
        let r1440 = [2560, 1440];
        let r4k = [3840, 2160];

        // Exact formatting and identity/antisymmetry invariants.
        assert_eq!(format_delta(-130), "-130 MB");
        assert_eq!(format_delta(85), "+85 MB");
        assert_eq!(format_delta(0), "0 MB");
        assert_eq!(delta_mib("unknown_cvar", "low", "high", r1080), None);
        assert_eq!(delta_mib("directional_shadow_quality", "high", "medium", r1080), Some(-130));
        assert_eq!(delta_mib("directional_shadow_quality", "medium", "high", r1080), Some(130));
        assert_eq!(delta_mib("directional_shadow_quality", "default", "medium", r1080), Some(0));

        // Calibrated key deltas at 1080p.
        assert_eq!(delta_mib("global_illumination_quality", "medium", "high", r1080), Some(85));
        assert_eq!(delta_mib("global_illumination_quality", "high", "medium", r1080), Some(-85));
        assert_eq!(delta_mib("texture_detail", "full", "1 level down", r1080), Some(-150));
        assert_eq!(delta_mib("texture_detail", "full", "2 levels down", r1080), Some(-250));
        assert_eq!(delta_mib("frame_generation", "off", "2x", r1080), Some(290));
        assert_eq!(delta_mib("frame_generator", "dlss", "fsr", r1080), Some(45));
        assert_eq!(delta_mib("ray_reconstruction", "off", "on", r1080), Some(310));
        assert_eq!(delta_mib("volumetrics_raymarch_resolution_unclamped", "off", "on", r1080), Some(85));
        assert_eq!(delta_mib("shadow_particle_shadows", "off", "on", r1080), Some(25));

        // Monotonicity across quality tiers and resolutions.
        for key in [
            "global_illumination_quality",
            "bounced_light_detail",
            "reflection_quality",
            "rt_local_shadows",
            "volumetrics_quality",
            "volumetrics_lighting_quality",
            "directional_shadow_quality",
            "shadow_soft_shadows",
            "shadow_alpha_shadow_quality",
        ] {
            let lm = delta_mib(key, "low", "medium", r1080).unwrap();
            let mh = delta_mib(key, "medium", "high", r1080).unwrap();
            let hu = delta_mib(key, "high", "ultra", r1080).unwrap();
            assert!(lm > 0 && mh > 0 && hu > 0, "{key}: {lm} {mh} {hu}");
        }

        // Resolution scaling increases pass delta monotonically from 720p -> 1080p -> 1440p -> 4K.
        let gi_720 = delta_mib("global_illumination_quality", "low", "ultra", r720).unwrap();
        let gi_1080 = delta_mib("global_illumination_quality", "low", "ultra", r1080).unwrap();
        let gi_1440 = delta_mib("global_illumination_quality", "low", "ultra", r1440).unwrap();
        let gi_4k = delta_mib("global_illumination_quality", "low", "ultra", r4k).unwrap();
        assert!(gi_720 < gi_1080 && gi_1080 < gi_1440 && gi_1440 < gi_4k);

        // Upscaler modes scale monotonically.
        let u_perf = delta_mib("upscaler_mode", "quality", "performance", r1080).unwrap();
        let u_bal = delta_mib("upscaler_mode", "quality", "balanced", r1080).unwrap();
        let u_nat = delta_mib("upscaler_mode", "quality", "native", r1080).unwrap();
        assert!(u_perf < u_bal && u_bal < 0 && u_nat > 0);

        // Total baseline and delta consistency.
        let base_1080 = estimated_total_mib(r1080, |_| None);
        assert_eq!(base_1080, 5650);
        let with_fg = estimated_total_mib(r1080, |k| (k == "frame_generation").then(|| "2x".into()));
        assert_eq!(with_fg - base_1080, 290);
        let with_shadow_drop = estimated_total_mib(r1080, |k| (k == "directional_shadow_quality").then(|| "low".into()));
        assert_eq!(base_1080 - with_shadow_drop, 64);

        // Wave D3.7 sub-pass VRAM delta calibration.
        assert_eq!(delta_mib("sun_shadow_resolution", "1280", "2048", r1080), Some(130));
        assert_eq!(delta_mib("sun_shadow_resolution", "1280", "1536", r1080), Some(34));
        assert_eq!(delta_mib("cloud_shadows", "512", "1536", r1080), Some(44));
        assert_eq!(delta_mib("full_res_reflections", "off", "on", r1080), Some(115));
        assert_eq!(delta_mib("wake_distance", "128m", "64m", r1080), None);
        assert_eq!(delta_mib("wake_distance", "128m", "192m", r1080), Some(18));
        assert_eq!(delta_mib("wake_distance", "128m", "256m", r1080), Some(42));
    }
}
