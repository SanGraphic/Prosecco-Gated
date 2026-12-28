use crate::{
    hardware::Hardware,
    settings::{self, Values},
};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::{fs, io::ErrorKind, path::Path};

#[derive(Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Recommendation {
    pub tier: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_tier: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limiting_factors: Vec<String>,
    pub settings: Values,
    pub stream_budget: u64,
}

// A recommendation is a starting point, never a throughput or cooling estimate.
// Do not force a vendor SDK from an ambiguous inventory or a GTX family label.
pub(crate) fn recommend(hw: &Hardware) -> Option<Recommendation> {
    let name = hw.gpu.as_deref()?;
    let vram = hw.vram_bytes? as u64;
    let ram = hw.ram_bytes?;
    // Windows reports one when available_parallelism fails. Do not turn
    // an ambiguous sample into a low-quality preset. Model names alone
    // cannot establish CPU throughput or a laptop's thermal limits.
    if name.contains(',')
        || name.trim().is_empty()
        || vram == 0
        || ram == 0
        || hw.logical_cores <= 1
        || crate::hardware::architecture(Some(name)) != hw.arch
    {
        return None;
    }
    let upscaler = match hw.vendor_id? {
        0x10de
            if name.to_ascii_lowercase().contains("rtx")
                && matches!(hw.arch.as_str(), "turing" | "ampere" | "ada" | "blackwell") =>
        {
            "dlss"
        }
        0x1002 if matches!(hw.arch.as_str(), "rdna2" | "rdna3" | "rdna4") => "fsr",
        0x8086 if hw.arch == "arc" => "xess",
        _ => return None,
    };
    // DXGI reported 5.8 GiB on a 6141 MiB RTX 4050 Laptop. Allow 5%,
    // rounded up to a 64 MiB block and capped at 512 MiB, for the label
    // and recommendation only. Never change the reported bytes or hard cap.
    let class = [4u64, 6, 8, 10, 12, 16].into_iter().rfind(|gb| {
        let nominal = gb * 1024;
        let allowance = (nominal.div_ceil(20 * 64) * 64).min(512);
        vram >= (nominal - allowance) << 20
    })?;
    let ram_cap = match ram >> 30 {
        0..=10 => 4,
        11..=14 => 6,
        15..=29 => 12,
        _ => 16,
    };
    let cpu_cap = match hw.logical_cores {
        2..=3 => 4,
        4..=7 => 6,
        8..=11 => 12,
        _ => 16,
    };
    let caps = [
        ("ram", ram_cap),
        ("logicalCores", cpu_cap),
        ("laptop", if hw.gpu_laptop == Some(true) { 10 } else { 16 }),
    ];
    let effective = caps.iter().fold(class, |tier, &(_, cap)| tier.min(cap));
    // Report binding constraints only, including ties.
    let limiting_factors = caps
        .into_iter()
        .filter(|&(_, cap)| effective < class && cap == effective)
        .map(|(reason, _)| reason.to_owned())
        .collect();
    // Category targets only. The native pool remains available for required loads.
    // The lower three track half of the 85% physical-memory ceiling, rounded
    // down. Higher classes approach the Series S/X pools (3977/6236 MiB).
    let (stream_budget, streaming) = match effective {
        4 => (1664, "medium"),
        6 => (2560, "medium"),
        8 => (3456, "high"),
        10 => (3968, "high"),
        12 => (5120, "ultra"),
        _ => (6208, "ultra"),
    };
    let label = |class: u64| {
        if class == 16 {
            "16+ GB".to_owned()
        } else {
            format!("{class} GB")
        }
    };
    let mode = if effective >= 12 {
        "ultra quality"
    } else {
        "quality"
    };
    Some(Recommendation {
        tier: label(class),
        effective_tier: Some(label(effective)),
        limiting_factors,
        stream_budget,
        settings: Values::from([
            ("texture_streaming_quality".into(), streaming.into()),
            ("texture_detail".into(), "full".into()),
            ("upscaler".into(), upscaler.into()),
            ("upscaler_mode".into(), mode.into()),
        ]),
    })
}

pub(crate) fn plain(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    !meta.is_symlink()
}

fn empty_or_absent(dir: &Path) -> Result<bool> {
    match fs::symlink_metadata(dir) {
        Ok(meta) if meta.is_dir() && plain(&meta) => Ok(fs::read_dir(dir)?.next().is_none()),
        Ok(_) => Ok(false),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn seed(base: &Path, data: &Path, recommendation: &Recommendation) -> Result<bool> {
    if data != base.join("data") || !plain(&fs::symlink_metadata(base)?) {
        return Ok(false);
    }
    let config = base.join("launcher-config.json");
    if !crate::first_run::no_config(&config) {
        if !plain(&fs::symlink_metadata(&config)?) {
            return Ok(false);
        }
        let Some(saved) = crate::Config::read_saved(base)? else {
            return Ok(false);
        };
        if saved.paths.data_dir != data
            || saved.launch != crate::LaunchOptions::default()
            || saved.active_profile != "Default"
            || !saved.profiles.is_empty()
        {
            return Ok(false);
        }
    }
    let path = settings::path(data);
    // Embed the pending budget in the same no-clobber publication as the INI.
    // Before the wizard's first config save, an unchanged seed can resume without
    // writing the file again. Any edit, extra save or changed recommendation wins.
    let contents = format!(
        "; Prosecco {} first setup, stream MiB {}\r\n{}",
        env!("CARGO_PKG_VERSION"),
        recommendation.stream_budget,
        settings::rewrite("", &recommendation.settings)?
    );
    if !empty_or_absent(data)? {
        if !crate::first_run::no_config(&config) {
            return Ok(false);
        }
        for p in [data, path.parent().unwrap(), path.as_path()] {
            if crate::first_run::no_config(p) || !plain(&fs::symlink_metadata(p)?) {
                return Ok(false);
            }
        }
        return Ok(fs::read_dir(data)?.count() == 1
            && fs::read_dir(path.parent().unwrap())?.count() == 1
            && fs::symlink_metadata(&path)?.is_file()
            && fs::metadata(&path)?.len() == contents.len() as u64
            && fs::read(&path)? == contents.as_bytes());
    }
    fs::create_dir_all(data)?;
    if !plain(&fs::symlink_metadata(data)?) {
        return Ok(false);
    }
    let title = data.join("7952987A");
    match fs::create_dir(&title) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::AlreadyExists => return Ok(false),
        Err(e) => return Err(e.into()),
    }
    if !plain(&fs::symlink_metadata(&title)?) {
        return Ok(false);
    }
    let staged = settings::stage_write(&path, contents.as_bytes())?;
    match staged.persist_noclobber(path) {
        Ok(_) => Ok(true),
        Err(e) if e.error.kind() == ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e.error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Hardware {
        serde_json::from_value(serde_json::json!({
            "gpu":"NVIDIA GeForce RTX 4050 Laptop GPU","arch":"ada","vendorId":4318,
            "ramBytes":17179869184u64,"vramBytes":6442450944u64,"logicalCores":12,
            "gpuLaptop":true,"os":"windows"
        }))
        .unwrap()
    }
    #[test]
    fn adaptive47_dxgi_shortfall_and_adjacent_boundaries() {
        let mut hw = fixture();
        for bytes in [23usize << 28, (58usize << 30) / 10, 6141usize << 20] {
            hw.vram_bytes = Some(bytes);
            let p = recommend(&hw).unwrap();
            assert_eq!(p.tier, "6 GB");
            assert_eq!(p.stream_budget, 2560);
            assert_eq!(hw.vram_bytes, Some(bytes));
        }
        for (threshold, lower, upper) in [
            (3840usize, None, "4 GB"),
            (5824, Some("4 GB"), "6 GB"),
            (7744, Some("6 GB"), "8 GB"),
            (9728, Some("8 GB"), "10 GB"),
            (11776, Some("10 GB"), "12 GB"),
            (15872, Some("12 GB"), "16+ GB"),
        ] {
            let boundary = threshold << 20;
            hw.vram_bytes = Some(boundary - 1);
            assert_eq!(recommend(&hw).map(|r| r.tier).as_deref(), lower);
            for bytes in [boundary, boundary + 1] {
                hw.vram_bytes = Some(bytes);
                assert_eq!(recommend(&hw).unwrap().tier, upper);
            }
        }
    }

    #[test]
    fn adaptive47_tiers_keep_full_detail_and_require_vendor_evidence() {
        let mut hw = fixture();
        let p = recommend(&hw).unwrap();
        assert_eq!(p.tier, "6 GB");
        assert_eq!(p.stream_budget, 2560);
        assert_eq!(p.settings["upscaler"], "dlss");
        assert_eq!(crate::hardware::architecture(hw.gpu.as_deref()), "ada");
        assert_eq!(p.settings["texture_detail"], "full");
        hw.vram_bytes = Some(12 << 30);
        hw.ram_bytes = Some(32 << 30);
        assert_eq!(recommend(&hw).unwrap().stream_budget, 3968);
        hw.gpu = Some("NVIDIA GeForce RTX 4090".into());
        hw.gpu_laptop = None;
        for (gb, target) in [
            (4u64, 1664),
            (6, 2560),
            (8, 3456),
            (10, 3968),
            (12, 5120),
            (16, 6208),
        ] {
            hw.vram_bytes = Some(((gb * 1024 - 64) << 20) as usize);
            let rec = recommend(&hw).unwrap();
            assert_eq!(rec.stream_budget, target);
            assert!(settings::rewrite("", &rec.settings).is_ok());
        }
        hw.logical_cores = 4;
        assert_eq!(recommend(&hw).unwrap().stream_budget, 2560);
        hw.ram_bytes = Some(8 << 30);
        assert_eq!(recommend(&hw).unwrap().stream_budget, 1664);
        hw.gpu = Some("GeForce GTX 1660".into());
        assert!(recommend(&hw).is_none());
        hw.vendor_id = None;
        assert!(recommend(&hw).is_none());
    }
    #[test]
    fn adaptive47_effective_laptop_and_desktop_limits() {
        let mut hw = fixture();
        let native = recommend(&hw).unwrap();
        assert_eq!(native.effective_tier.as_deref(), Some("6 GB"));
        assert!(native.limiting_factors.is_empty());
        hw.gpu = Some("NVIDIA GeForce RTX 4090 Laptop GPU".into());
        hw.vram_bytes = Some(16 << 30);
        hw.ram_bytes = Some(32 << 30);
        let mobile = recommend(&hw).unwrap();
        assert_eq!(mobile.tier, "16+ GB");
        assert_eq!(mobile.effective_tier.as_deref(), Some("10 GB"));
        assert_eq!(mobile.limiting_factors, ["laptop"]);
        assert_eq!(mobile.stream_budget, 3968);
        hw.gpu = Some("NVIDIA GeForce RTX 4090".into());
        hw.gpu_laptop = None;
        hw.logical_cores = 24;
        hw.vram_bytes = Some(24 << 30);
        let desktop = recommend(&hw).unwrap();
        assert_eq!(desktop.stream_budget, 6208);
        assert_eq!(desktop.settings["texture_detail"], "full");
        assert_eq!(desktop.settings["upscaler_mode"], "ultra quality");
        let json = serde_json::to_value(&desktop).unwrap();
        assert_eq!(json["effectiveTier"], "16+ GB");
        assert!(json.get("limitingFactors").is_none());
        hw.logical_cores = 8;
        hw.ram_bytes = Some(16 << 30);
        let limited = recommend(&hw).unwrap();
        assert_eq!(limited.limiting_factors, ["ram", "logicalCores"]);
        assert_eq!(limited.effective_tier.as_deref(), Some("12 GB"));
    }

    #[test]
    fn adaptive47_ambiguous_samples_are_not_seeded() {
        let mut hw = fixture();
        for count in [0, 1] {
            hw.logical_cores = count;
            assert!(recommend(&hw).is_none());
        }
        hw.logical_cores = 12;
        for vendor in [None, Some(0), Some(0x1002), Some(0x8086)] {
            hw.vendor_id = vendor;
            assert!(recommend(&hw).is_none());
        }
        hw.vendor_id = Some(0x10de);
        hw.arch = "ampere".into();
        assert!(recommend(&hw).is_none());
    }

    #[test]
    fn adaptive47_seed_only_pristine_portable_data() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        let data = base.join("data");
        let rec = recommend(&fixture()).unwrap();
        assert!(!seed(base, &base.join("other"), &rec).unwrap());
        assert!(seed(base, &data, &rec).unwrap());
        let path = settings::path(&data);
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .contains("upscaler = dlss")
        );
        assert!(seed(base, &data, &rec).unwrap());
        let mut changed = rec.clone();
        changed.stream_budget += 1;
        assert!(!seed(base, &data, &changed).unwrap());
        fs::write(&path, "gamma = 12").unwrap();
        assert!(!seed(base, &data, &rec).unwrap());
        assert_eq!(fs::read_to_string(path).unwrap(), "gamma = 12");
        let tmp = tempfile::tempdir().unwrap();
        let mut saved = crate::Config::default();
        saved.paths.data_dir = tmp.path().join("data");
        let file = tmp.path().join("launcher-config.json");
        fs::write(&file, serde_json::to_vec(&saved).unwrap()).unwrap();
        assert!(seed(tmp.path(), &saved.paths.data_dir, &rec).unwrap());
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("launcher-config.json"), "{}").unwrap();
        assert!(!seed(tmp.path(), &tmp.path().join("data"), &rec).unwrap());
    }
}
