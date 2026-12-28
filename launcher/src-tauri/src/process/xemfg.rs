//! A single, explicitly selected frame generator for this child. The settings
//! file still records XeSS. Never edit the plugin's shared configuration.
use super::*;

fn input(vendor: Option<u32>, arch: &str, up: &str) -> Result<&'static str> {
    match vendor {
        Some(0x10de) if matches!(arch, "turing" | "ampere" | "ada" | "blackwell") => {
            Ok("streamline")
        }
        Some(0x1002 | 0x8086) if up == "xess" => Ok("direct"),
        Some(0x1002 | 0x8086) => anyhow::bail!(
            "Choose XeSS upscaling for standalone XeMFG or choose ordinary XeSS frame generation."
        ),
        _ => anyhow::bail!(
            "XeMFG needs a recognised RTX, AMD or Intel adapter. Choose ordinary XeSS instead."
        ),
    }
}

fn configure(cmd: &mut Command, dir: &Path, plugin: &Path, route: &str, n: u32) -> Result<()> {
    ensure!((2..=4).contains(&n), "Choose 2x, 3x or 4x for XeMFG");
    let options = serde_json::json!({
        "multiplier":n,"mode":"fixed","followGame":false,
        "xemfgStandalone":1,"xemfgFrames":n,"xemfgDynamic":0,
        "xemfgStreamline":if route=="direct" {2} else {0}
    });
    let path = dir.join("RTXMFG-Universal.json");
    fs::write(&path, serde_json::to_vec(&options)?)?;
    cmd.env("LARP_MFG_UNLOCKER", plugin)
        .env("PROSECCO_XEMFG", route)
        .env("RTX_MFG_CONFIG_PATH", path)
        .env("RTX_MFG_STATUS_PATH", dir.join("status.json"))
        .env("LARP_XESS_FG", "0")
        .env(
            "LARP_FRAME_GENERATION",
            if route == "direct" { "off" } else { "2x" },
        );
    if route == "streamline" {
        cmd.env("LARP_FRAME_GENERATOR", "dlss");
    }
    Ok(())
}

pub(super) fn prepare(
    cmd: &mut Command,
    config: &Config,
    root: &Path,
    kind: Kind,
    hw: &crate::hardware::Hardware,
    changes: &Values,
) -> Result<Option<tempfile::TempDir>> {
    let launch = &config.launch;
    if kind != Kind::Play || !launch.xe_mfg {
        return Ok(None);
    }
    let mut saved = settings::load(&config.paths.data_dir)?;
    saved.extend(changes.clone());
    let val = |key: &str| saved.get(key).map(String::as_str).unwrap_or("default");
    if val("frame_generator") != "xess" || matches!(val("frame_generation"), "off" | "default") {
        return Ok(None);
    }
    let n = match val("frame_generation") {
        "2x" => 2,
        "3x" => 3,
        "4x" => 4,
        _ => anyhow::bail!("Choose a supported XeMFG rate"),
    };
    ensure!(launch.dlss_int8=="off" && launch.mfg_unlocker.as_os_str().is_empty()
        && val("frame_warp")!="on" && val("neural_rendering")!="on"
        && matches!(crate::anr::renderer_status(Some(root), true),crate::anr::State::Missing),
        "XeMFG needs stock runtimes without OptiScaler, custom MFG, Frame Warp, DLSS INT8 or Neural Rendering.");
    for name in [
        "LARP_FRAME_GENERATOR",
        "LARP_XESS_FG",
        "LARP_FRAME_GENERATION",
        "LARP_MFG_UNLOCKER",
        "LARP_DLSS_INT8_FG",
        "LARP_FRAME_WARP",
        "LARP_NEURAL_RENDERING",
    ] {
        ensure!(
            std::env::var_os(name).is_none(),
            "Clear {name} first or choose ordinary XeSS."
        );
    }
    let route = input(hw.vendor_id, &hw.arch, val("upscaler"))?;
    let plugin = crate::runtimes::xe_plugin(root, route == "streamline").context(
        "Check the pinned XeSS, MFG Unlocker and any required Streamline files under Runtimes",
    )?;
    let session = tempfile::Builder::new()
        .prefix("prosecco-xemfg-")
        .tempdir()?;
    configure(cmd, session.path(), &plugin, route, n)?;
    Ok(Some(session))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn xemfg65_input_matrix_does_not_claim_fsr2_support() {
        for arch in ["turing", "ampere", "ada", "blackwell"] {
            assert_eq!(input(Some(0x10de), arch, "dlss").unwrap(), "streamline");
        }
        for vendor in [0x1002, 0x8086] {
            assert_eq!(input(Some(vendor), "", "xess").unwrap(), "direct");
            assert!(input(Some(vendor), "", "fsr").is_err());
        }
        assert!(input(None, "", "xess").is_err());
        assert!(input(Some(0x10de), "unknown", "xess").is_err());
    }
    #[test]
    fn xemfg65_only_one_output_and_private_config() {
        for route in ["streamline", "direct"] {
            for rate in 2..=4 {
                let d = tempfile::tempdir().unwrap();
                let mut c = Command::new("unused");
                configure(&mut c, d.path(), Path::new("mfg.dll"), route, rate).unwrap();
                let env = |k: &str| {
                    c.get_envs()
                        .find(|(s, _)| *s == k)
                        .unwrap()
                        .1
                        .unwrap()
                        .to_owned()
                };
                assert_eq!(env("LARP_XESS_FG"), "0");
                assert_eq!(
                    env("LARP_FRAME_GENERATION"),
                    if route == "direct" { "off" } else { "2x" }
                );
                let json: serde_json::Value =
                    serde_json::from_slice(&fs::read(env("RTX_MFG_CONFIG_PATH")).unwrap()).unwrap();
                assert_eq!(json["xemfgFrames"], rate);
                assert_eq!(json["xemfgStandalone"], 1);
            }
        }
    }
}
