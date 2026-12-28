use serde::{Deserialize, Serialize};

pub(crate) use crate::platform::detect as for_diagnostics;

pub(crate) fn detect() -> Hardware {
    let mut hw = crate::platform::detect();
    hw.ram_bytes = crate::cpu::ram_bytes();
    hw.cpu_name = crate::cpu::cpu_name();
    hw.gpu_laptop = laptop_marker(hw.gpu.as_deref());
    hw
}

// An unlabeled adapter may still be mobile. Never infer chassis or power limits.
fn laptop_marker(name: Option<&str>) -> Option<bool> {
    // Linux reports comma-separated inventories without a selected adapter.
    name.filter(|label| !label.contains(','))?
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| ["laptop", "notebook", "mobile"].iter().any(|label| word.eq_ignore_ascii_case(label)))
        .then_some(true)
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AdditionalAdapter {
    pub gpu: String,
    pub vram_bytes: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver_version: Option<String>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hardware {
    pub gpu: Option<String>,
    pub arch: String,
    pub vendor_id: Option<u32>,
    pub vram_bytes: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_hz: Option<u32>,
    /// What Windows would let one program use of the card's memory right
    /// now. Other programs lower it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vram_allowed_bytes: Option<u64>,
    /// Hardware GPU scheduling, which DLSS frame generation needs. Only
    /// read for NVIDIA cards.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_scheduling: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_battery: Option<bool>,
    pub logical_cores: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ram_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_laptop: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommendation: Option<crate::adaptive::Recommendation>,
    pub os: String,
    pub driver: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver_version: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) additional_adapters: Vec<AdditionalAdapter>,
}

// Keep the ordering policy in sync with outputSize in controls.ts.
pub(crate) fn default_resolution(console: &str, display: Option<(u32, u32)>) -> &'static str {
    let x = console == "series-x";
    let Some((width, height)) = display else {
        return if x { "3840x2160" } else { "1920x1080" };
    };
    let cap = if x { 3840 * 2400 } else { 2560 * 1440 };
    crate::settings::SETTINGS
        .iter()
        .find(|def| def.key == "resolution")
        .unwrap()
        .choices
        .iter()
        .filter_map(|choice| {
            let (w, h) = choice.text.split_once('x')?;
            let (w, h) = (w.parse::<u32>().ok()?, h.parse::<u32>().ok()?);
            let same_aspect = u64::from(w) * u64::from(height) == u64::from(h) * u64::from(width);
            (w <= width && h <= height && w * h <= cap).then_some(((same_aspect, w * h), choice.text))
        })
        .max_by_key(|&(rank, _)| rank)
        .map_or("1280x720", |(_, size)| size)
}

#[test]
fn auto_resolution_respects_display_aspect_and_console_budget() {
    for (display, s, x) in [
        (None, "1920x1080", "3840x2160"),
        (Some((3840, 2400)), "1920x1200", "3840x2400"),
        (Some((3840, 2160)), "2560x1440", "3840x2160"),
        (Some((3440, 1440)), "2560x1440", "3440x1440"),
        (Some((2880, 1800)), "1920x1200", "2560x1600"),
        (Some((1366, 768)), "1280x720", "1280x720"),
        (Some((1024, 600)), "1280x720", "1280x720"),
    ] {
        assert_eq!(default_resolution("series-s", display), s);
        assert_eq!(default_resolution("series-x", display), x);
    }
}

pub(crate) fn architecture(name: Option<&str>) -> String {
    adapter_family(name.unwrap_or_default()).into()
}

// Keep this classifier in sync with larp-gpu's overlay/advisor.rs.
fn adapter_family(adapter: &str) -> &'static str {
    let lower = adapter.split('\0').next().unwrap_or_default().to_ascii_lowercase();
    if lower.contains(',') { return "unknown"; }
    // Workstation model numbers overlap multiple GeForce generations.
    if lower.contains("rtx") {
        for word in lower.split_ascii_whitespace() {
            match word {
                "blackwell" => return "blackwell",
                "ada" => return "ada",
                "quadro" => return "turing",
                _ => {}
            }
        }
    }
    if let Some((_, suffix)) = lower.split_once("rx") {
        let model = suffix.trim_start().as_bytes();
        if model.iter().take_while(|b| b.is_ascii_digit()).count() == 4 {
            return match model[0] {
                b'6' => "rdna2",
                b'7' => "rdna3",
                b'9' => "rdna4",
                _ => "unknown",
            };
        }
    }
    for (model, arch) in [("prow6", "rdna2"), ("prow7", "rdna3"), ("8060s", "rdna3"), ("8050s", "rdna3")] {
        if lower.contains("radeon") && lower.replace(' ', "").contains(model) {
            return arch;
        }
    }
    // "RTX 3050 6GB" is a 3050, not a 30506.
    let name = lower.split(' ').filter(|word| !crate::speed::is_size(word)).collect::<String>();
    for (model, arch) in [
        ("titanrtx", "turing"),
        ("rtxa", "ampere"),
        ("rtx2050", "ampere"),
        ("rtx20", "turing"),
        ("gtx16", "turing"),
        ("rtx30", "ampere"),
        ("rtx40", "ada"),
        ("rtx50", "blackwell"),
        ("intel(r)arc", "arc"),
        ("intelarc", "arc"),
    ] {
        let Some((_, suffix)) = name.split_once(model) else { continue };
        let digits = suffix.bytes().take_while(u8::is_ascii_digit).count();
        let matches = match model {
            "rtx20" | "rtx30" | "rtx40" | "rtx50" | "gtx16" => digits == 2,
            "rtxa" => (3..=4).contains(&digits),
            "rtx2050" => digits == 0,
            _ => true,
        };
        if matches {
            return arch;
        }
    }
    "unknown"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_memory_size_in_the_name_is_not_part_of_the_model() {
        for (name, arch) in [
            ("NVIDIA GeForce RTX 3050 6GB Laptop GPU", "ampere"),
            ("NVIDIA GeForce RTX 3050 6GB", "ampere"),
            ("NVIDIA RTX A2000 12GB", "ampere"),
            ("NVIDIA RTX A2000 8GB Laptop GPU", "ampere"),
            ("NVIDIA GeForce RTX 5060 Ti 16GB", "blackwell"),
        ] {
            assert_eq!(architecture(Some(name)), arch, "{name}");
        }
    }

    #[test]
    fn test7_hw_ambiguous_gpu_labels_do_not_imply_architecture() {
        for name in ["RTX 40", "RTX 40500", "RTX Adapter", "Intel Arc, RTX 4090", "Unknown\0RTX 4090"] {
            assert_eq!(architecture(Some(name)), "unknown", "{name}");
        }
        assert_eq!(architecture(Some("RTX 4050 Laptop GPU")), "ada");
        assert_eq!(laptop_marker(Some("RTX 4050 80W")), None);
    }

    #[test]
    fn adaptive47_laptop_requires_explicit_marker_on_primary_adapter() {
        for name in ["RTX 4060 Laptop GPU", "Radeon (Mobile)", "NOTEBOOK-GPU"] {
            assert_eq!(laptop_marker(Some(name)), Some(true));
        }
        for name in [None, Some(""), Some("GeForce RTX 4060"), Some("Automobile"),
            Some("Arc A770"), Some("card0 Arc, card1 Laptop GPU")] {
            assert_eq!(laptop_marker(name), None);
        }
    }

    #[test]
    fn adaptive47_optional_facts_round_trip_without_a_recommendation() {
        let json = serde_json::json!({
            "gpu": "RTX 4060 Laptop GPU", "arch": "ada", "vendorId": 0x10de,
            "vramBytes": 8589934592u64, "logicalCores": 8, "os": "Windows", "driver": null,
            "ramBytes": 17179869184u64, "cpuName": "Example CPU", "gpuLaptop": true
        });
        let hw: Hardware = serde_json::from_value(json.clone()).unwrap();
        assert!(hw.recommendation.is_none());
        assert_eq!(serde_json::to_value(hw).unwrap(), json);
    }

    #[test]
    fn hardware_json_round_trips_with_and_without_driver_version() {
        let mut json = serde_json::json!({
            "gpu": "RTX 3070", "arch": "ampere", "vendorId": 0x10de,
            "vramBytes": 8589934592u64, "logicalCores": 8, "os": "Windows",
            "driver": "572.42",
        });
        let old: Hardware = serde_json::from_value(json.clone()).unwrap();
        assert!(old.driver_version.is_none());
        assert_eq!(serde_json::to_value(old).unwrap(), json);

        json["driverVersion"] = "32.0.15.7242 (NVIDIA 572.42)".into();
        json["additionalAdapters"] = serde_json::json!([
            {"gpu": "Intel Arc", "vramBytes": 0, "driverVersion": "32.0.101.6559"},
            {"gpu": "Other", "vramBytes": 1024},
        ]);
        let current: Hardware = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(serde_json::to_value(current).unwrap(), json);
    }

    #[test]
    fn adapter_names_identify_only_known_families() {
        for (name, arch) in [
            ("GeForce RTX 2080 Ti", "turing"),
            ("card0 NVIDIA GeForce RTX 3070 Laptop GPU", "ampere"),
            ("rtx4060ti", "ada"),
            ("NVIDIA GeForce RTX 5090 D", "blackwell"),
            ("AMD Radeon RX 6700 XT", "rdna2"),
            ("Radeon RX 7900XTX", "rdna3"),
            ("RX 9070 XT", "rdna4"),
            ("Intel(R) Arc(TM) A770 Graphics", "arc"),
            ("Intel Arc B580", "arc"),
            ("Intel UHD Graphics", "unknown"),
            ("GeForce GTX 1660 SUPER", "turing"),
            ("NVIDIA TITAN RTX", "turing"),
            ("Quadro RTX 5000", "turing"),
            ("RTX 2050", "ampere"),
            ("RTX A4000", "ampere"),
            ("RTX A5000", "ampere"),
            ("RTX A6000", "ampere"),
            ("RTX 2000 Ada", "ada"),
            ("NVIDIA RTX 5000 Ada Generation", "ada"),
            (
                "NVIDIA RTX PRO 6000 Blackwell Workstation Edition",
                "blackwell",
            ),
            ("AMD Radeon PRO W6800", "rdna2"),
            ("AMD Radeon PRO W7900", "rdna3"),
            ("AMD Radeon(TM) 8060S Graphics", "rdna3"),
            ("AMD Radeon Pro W5700", "unknown"),
            ("AMD Radeon RX 640", "unknown"),
            ("Radeon RX 640 4GB", "unknown"),
            ("Radeon RX 790", "unknown"),
            ("Radeon RX7900XTX", "rdna3"),
            ("AMD Radeon RX 67000", "unknown"),
            ("AMD Radeon RX 580", "unknown"),
            ("Microsoft Basic Display Adapter", "unknown"),
        ] {
            assert_eq!(architecture(Some(name)), arch, "{name}");
        }
        assert_eq!(architecture(None), "unknown");
    }

    #[test]
    fn neural_rendering_receives_the_adapter_name_and_pci_vendor_even_without_a_driver_version() {
        for (name, vendor) in [
            (Some("NVIDIA GeForce RTX 2060"), Some(0x10de)),
            (Some("NVIDIA GeForce RTX 3070 Laptop GPU"), Some(0x10de)),
            (Some("NVIDIA GeForce RTX 4090 D"), Some(0x10de)),
            (Some("NVIDIA GeForce RTX 5070 Ti"), Some(0x10de)),
            (Some("NVIDIA GeForce GTX 1660"), Some(0x10de)),
            (Some("AMD Radeon RX 7900 XTX"), Some(0x1002)),
            (None, None),
        ] {
            let hardware = Hardware {
                arch: architecture(name),
                gpu: name.map(str::to_owned),
                vendor_id: vendor,
                logical_cores: 8,
                os: "Windows".into(),
                ..Default::default()
            };
            let json = serde_json::to_value(hardware).unwrap();
            assert_eq!(json["gpu"].as_str(), name);
            assert_eq!(json["arch"], architecture(name));
            assert_eq!(json["vendorId"].as_u64(), vendor.map(u64::from));
        }
    }
}
