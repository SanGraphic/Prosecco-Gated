//! What a player can copy to tell us how a drive went: the PC, the settings
//! that matter and the numbers. Built only from known choices, hardware names
//! and figures, so no path, name or account can be in it. It is shown first
//! and copied only on a press; nothing is ever sent.

use crate::{
    Config, Reply,
    hardware::Hardware,
    look_back::{self, Moment, Session},
    reply,
    settings::{self, Values},
};

const SHOWN: &[(&str, &str)] = &[
    ("upscaler", "upscaler"),
    ("upscaler_mode", "mode"),
    ("frame_generation", "generated frames"),
    ("texture_detail", "textures"),
    ("draw_scale", "draw distance"),
    ("crowd_density", "crowds"),
    ("traffic_density", "traffic"),
    ("frame_rate", "frame limit"),
];

fn gb(bytes: u64) -> String {
    format!("{:.0} GB", bytes as f64 / f64::from(1 << 30))
}

/// Names come from drivers; keep them to one short, plain line.
fn plain(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(80).collect::<String>().trim().to_owned()
}

fn time(seconds: f64) -> String {
    match (seconds / 60.0).round() as u64 {
        0 => "under a minute".into(),
        minutes if minutes < 60 => format!("{minutes} min"),
        minutes => format!("{} h {} min", minutes / 60, minutes % 60),
    }
}

fn write(hw: &Hardware, config: &Config, values: &Values, session: Option<&Session>, moments: &[Moment]) -> String {
    let mut lines = vec![format!("Prosecco {}", crate::updater::CURRENT_VERSION)];
    let mut pc = vec![hw.gpu.as_deref().map_or("Unknown graphics card".into(), plain)];
    pc.extend(hw.vram_bytes.map(|b| gb(b as u64)));
    pc.extend(hw.gpu_laptop.map(|laptop| if laptop { "laptop".into() } else { "desktop".into() }));
    pc.extend(hw.driver_version.as_deref().map(|d| format!("driver {}", plain(d))));
    pc.extend(hw.cpu_name.as_deref().map(plain));
    pc.push(format!("{} threads", hw.logical_cores));
    pc.extend(hw.ram_bytes.map(|b| format!("{} RAM", gb(b))));
    lines.push(format!("PC: {}", pc.join(", ")));

    let known = |value: &str| value.len() <= 24 && value.chars().all(|c| c.is_ascii_alphanumeric() || " -.x%".contains(c));
    let mut set = Vec::new();
    for (name, value) in [("size", &config.launch.resolution), ("reflections", &config.launch.beer_mode)] {
        if known(value) {
            set.push(format!("{name} {value}"));
        }
    }
    // `settings::load` only returns choices this version has.
    set.extend(SHOWN.iter().filter_map(|(key, name)| Some(format!("{name} {}", values.get(*key)?))));
    lines.push(format!("Settings: {}", set.join(", ")));

    if let Some(s) = session {
        let mut drive = format!("Last drive: {} of play at {:.0} real FPS", time(s.play.seconds), s.play.fps);
        if s.city.seconds >= 60.0 {
            drive += &format!(", {} in the busy city at {:.0}", time(s.city.seconds), s.city.fps);
        }
        lines.push(drive);
        if s.line_mb > 0.0 {
            lines.push(format!(
                "Graphics memory: {:.1} GB average, {:.1} GB peak, limit {:.1} GB, over it {:.0}% of the time",
                s.used_mb / 1024.0, s.peak_mb / 1024.0, s.line_mb / 1024.0, s.over_share * 100.0
            ));
        }
        for m in moments.iter().take(20) {
            let into = time(m.at.saturating_sub(s.started) as f64);
            let slowest = m.slowest_ms.iter().copied().fold(0.0, f64::max);
            let mut line = format!("Marked {into} in: {}", m.tag.as_deref().map_or("no word given".into(), plain));
            if slowest > 0.0 {
                line += &format!(", slowest frame {slowest:.0} ms");
            }
            lines.push(line);
        }
    } else {
        lines.push("No drive recorded yet.".into());
    }
    lines.join("\n")
}

#[tauri::command]
pub(crate) async fn drive_report(config: Config) -> Reply<String> {
    tauri::async_runtime::spawn_blocking(move || {
        let data = &config.paths.data_dir;
        let back = reply(look_back::read(data))?;
        let values = reply(settings::load(data))?;
        let hw = crate::hardware::detect();
        Ok(write(&hw, &config, &values, back.session.as_ref(), &back.moments))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::look_back::Stretch;

    #[test]
    fn a_report_says_what_matters_and_nothing_private() {
        let hw: Hardware = serde_json::from_value(serde_json::json!({
            "gpu": "NVIDIA GeForce RTX 4050 Laptop GPU", "arch": "ada", "vendorId": 4318, "vramBytes": 6_300_000_000u64,
            "logicalCores": 16, "ramBytes": 16_900_000_000u64, "gpuLaptop": true, "os": "Windows", "driver": null
        })).unwrap();
        let mut config = Config::default();
        config.paths.data_dir = r"C:\Users\someone\data".into();
        config.launch.resolution = r"C:\Users\someone".into();
        config.launch.beer_mode = "beer".into();
        let values = Values::from([("upscaler_mode".into(), "balanced".into()), ("texture_detail".into(), "2 levels down".into())]);
        let session = Session {
            started: 1000, play: Stretch { seconds: 4500.0, fps: 31.4 }, city: Stretch { seconds: 600.0, fps: 26.2 },
            used_mb: 4710.0, peak_mb: 5222.0, line_mb: 4803.0, over_share: 0.12, ..Default::default()
        };
        let moment = Moment { number: 1, at: 1720, tag: Some("Stutter".into()), says: None, slowest_ms: vec![30.0, 91.0] };
        let text = write(&hw, &config, &values, Some(&session), &[moment]);
        assert_eq!(text.lines().skip(1).collect::<Vec<_>>(), [
            "PC: NVIDIA GeForce RTX 4050 Laptop GPU, 6 GB, laptop, 16 threads, 16 GB RAM",
            "Settings: reflections beer, mode balanced, textures 2 levels down",
            "Last drive: 1 h 15 min of play at 31 real FPS, 10 min in the busy city at 26",
            "Graphics memory: 4.6 GB average, 5.1 GB peak, limit 4.7 GB, over it 12% of the time",
            "Marked 12 min in: Stutter, slowest frame 91 ms",
        ]);
        assert!(!text.contains("someone"));
        assert!(write(&hw, &config, &values, None, &[]).ends_with("No drive recorded yet."));
    }
}
