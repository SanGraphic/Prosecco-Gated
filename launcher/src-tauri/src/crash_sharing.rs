//! Only forward a closed set of fields from an observed, failed Play.
//! Never forward a crash file or SDK auto-captured context. No retries, disk queue or historical reports.
use crate::{Reply, hardware::Hardware, last_crash::LastCrash, settings};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

const ENDPOINT: &str =
    "https://o4512624794402816.ingest.de.sentry.io/api/4512670369972304/envelope/";
const PUBLIC_CLIENT_KEY: &str = "a8756c07e16652655950a49a4d03685c";
const YES: &[u8] = b"prosecco-v7-crash-summary-v1\n";

// Keep this outside portable copies, the save directory and importable settings.
fn preference() -> Option<PathBuf> {
    let parent = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    parent
        .is_absolute()
        .then(|| parent.join("Prosecco").join("crash-sharing-v1"))
}

fn allowed(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.len() == YES.len() as u64)
        && fs::read(path).is_ok_and(|bytes| bytes == YES)
}

fn set_at(path: &Path, enable: bool) -> anyhow::Result<bool> {
    if enable {
        fs::create_dir_all(path.parent().unwrap())?;
    }
    if enable || path.exists() {
        settings::atomic_write(path, if enable { YES } else { b"off\n" })?;
    }
    anyhow::ensure!(
        allowed(path) == enable,
        "Crash report preference was not saved"
    );
    Ok(enable)
}

#[tauri::command]
pub(crate) fn crash_sharing() -> bool {
    preference().is_some_and(|p| allowed(&p))
}

#[tauri::command]
pub(crate) fn set_crash_sharing(enabled: bool) -> Reply<bool> {
    let path = preference().ok_or("Local settings folder unavailable")?;
    set_at(&path, enabled)
        .map_err(|_| "Could not save the crash report choice. Check folder permissions.".into())
}

// No raw strings from crash logs, hardware descriptions, file names or player settings.
fn stage(crash: &LastCrash) -> &'static str {
    let Some(loss) = &crash.loss else {
        return "unknown";
    };
    let found = loss.found.as_deref().unwrap_or("").to_ascii_lowercase();
    if found.contains("deferred beer") {
        return "deferred-beer";
    }
    if found.contains("present") {
        return "present";
    }
    if found.contains("nothing that was sent") {
        return "queue-stall";
    }
    for name in [
        "textures",
        "streamline",
        "ending",
        "dlss",
        "rr",
        "submit",
        "device",
        "pipelines",
    ] {
        if loss.first.as_deref().and_then(|s| s.rsplit("::").next()) == Some(name) {
            return name;
        }
    }
    "unknown"
}

fn gpu_family(hw: &Hardware) -> &'static str {
    let gpu = hw.gpu.as_deref().unwrap_or("").to_ascii_lowercase();
    match hw.vendor_id {
        Some(0x10de) => ["rtx 20", "rtx 30", "rtx 40", "rtx 50", "gtx 16", "gtx 10"]
            .into_iter()
            .find(|g| gpu.contains(*g))
            .unwrap_or("nvidia"),
        Some(0x1002) => "amd",
        Some(0x8086) => "intel",
        _ => "other",
    }
}

fn known<'a>(input: &str, options: &[&'a str]) -> &'a str {
    options
        .iter()
        .copied()
        .find(|s| *s == input)
        .unwrap_or("unknown")
}

fn summary(crash: &LastCrash, hw: &Hardware, mode: &str, values: &settings::Values) -> Value {
    let code = crash
        .loss
        .as_ref()
        .and_then(|l| l.reason)
        .or(crash.code)
        .map(|n| format!("0x{n:08X}"))
        .unwrap_or_else(|| "unknown".to_owned());
    let where_seen = stage(crash);
    let label = if crash.card {
        "GPU failure"
    } else {
        "Game stopped"
    };
    let selected = |name: &str| values.get(name).map(String::as_str).unwrap_or("");
    let size = hw.vram_bytes.map_or("unknown", |bytes| match bytes >> 20 {
        0..=4608 => "up-to-4GB",
        4609..=6656 => "6GB",
        6657..=8704 => "8GB",
        8705..=12800 => "10-12GB",
        _ => "above-12GB",
    });
    let driver = hw
        .driver_version
        .as_deref()
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 20
                && s.split('.').count() == 4
                && s.split('.')
                    .all(|n| !n.is_empty() && n.len() <= 5 && n.bytes().all(|c| c.is_ascii_digit()))
        })
        .unwrap_or("unknown");
    let warning = crash
        .loss
        .as_ref()
        .is_some_and(|l| l.before.contains_key("Ray Reconstruction dropped out"));
    json!({
        "platform": "native", "level": "error", "environment": "desktop",
        "release": format!("prosecco@{}",crate::updater::CURRENT_VERSION),
        "message": format!("{label} {code} at {where_seen}"),
        "fingerprint": ["prosecco-v7", label, code, where_seen],
        "tags": {
            "code":code, "observed_at":where_seen, "gpu_family":gpu_family(hw), "vram":size, "driver":driver,
            "rr_dropout": if warning {"yes"} else {"not_seen"},
            "requested_reflections": known(mode, &["standard","lite","beer","plus","performance","adaptive","reblur","reblur-rr"]),
            "requested_fg":known(selected("frame_generation"), &["off","2x","3x","4x"]),
            "requested_upscaler":known(selected("upscaler"), &["off","dlss","fsr","xess","taa"]),
            "requested_rr":known(selected("ray_reconstruction"), &["off","on"])
        },
        "extra": {"minutes_before_exit":crash.minutes.min(1440)}
    })
}

// Sentry's event envelope avoids installing global process, telemetry or panic hooks.
fn send(event: &Value, consent: &Path) -> anyhow::Result<()> {
    let id = uuid::Uuid::new_v4().simple().to_string();
    let body = format!(
        "{}\n{}\n{}\n",
        json!({"event_id":id}),
        json!({"type":"event"}),
        event
    );
    let client = reqwest::blocking::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(6))
        .connect_timeout(Duration::from_secs(3))
        .build()?;
    anyhow::ensure!(allowed(consent), "Crash reporting off");
    let response = client
        .post(ENDPOINT)
        .header(
            "X-Sentry-Auth",
            format!(
                "Sentry sentry_version=7, sentry_key={PUBLIC_CLIENT_KEY}, sentry_client=prosecco/7"
            ),
        )
        .header("Content-Type", "application/x-sentry-envelope")
        .body(body)
        .send()?;
    anyhow::ensure!(
        response.status().is_success(),
        "Crash summary was not accepted ({})",
        response.status()
    );
    Ok(())
}

pub(crate) fn after_play(
    enabled_at_start: bool,
    crash: &LastCrash,
    hw: &Hardware,
    mode: &str,
    session: &Path,
) {
    if !enabled_at_start || !crash_sharing() {
        return;
    }
    let Some(path) = preference() else { return };
    let values = settings::parse(
        &settings::read_optional(&session.join("settings.ini")).unwrap_or_default(),
    );
    let event = summary(crash, hw, mode, &values);
    let _ = thread::Builder::new()
        .name("optional-crash-summary".into())
        .spawn(move || {
            // A network failure must not interrupt the next launch or retry an old crash.
            let _ = send(&event, &path);
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn v717_only_explicit_local_opt_in_allows_a_summary() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("choice");
        assert!(!allowed(&p));
        fs::write(&p, b"true").unwrap();
        assert!(!allowed(&p));
        assert!(set_at(&p, true).unwrap());
        assert!(!set_at(&p, false).unwrap());
        assert!(!allowed(&p));
    }

    #[test]
    fn v717_sensitive_fields_cannot_leave_the_launcher() {
        let private = r"C:\Users\SECRET\save.json";
        let mut loss = crate::process::card_loss::CardLoss::default();
        loss.found = Some(format!("deferred BEER {private}"));
        loss.reason = Some(0x887A0006);
        loss.before.insert(private.into(), 1);
        let crash = LastCrash {
            card: true,
            code: Some(0x887A0005),
            cause: private.into(),
            said: Some(private.into()),
            module: Some(private.into()),
            loss: Some(loss),
            ..Default::default()
        };
        let hw = Hardware {
            gpu: Some(format!("RTX 4050 {private}")),
            vendor_id: Some(0x10de),
            driver_version: Some(private.into()),
            ..Default::default()
        };
        let v = summary(
            &crash,
            &hw,
            private,
            &settings::Values::from([("upscaler".into(), private.into())]),
        );
        assert_eq!(v["tags"]["code"], "0x887A0006");
        assert_eq!(v["tags"]["observed_at"], "deferred-beer");
        assert_eq!(v["tags"]["gpu_family"], "rtx 40");
        assert!(!v.to_string().contains("SECRET"));
        for key in [
            "request",
            "user",
            "server_name",
            "breadcrumbs",
            "attachments",
            "stacktrace",
        ] {
            assert!(v.get(key).is_none());
        }
    }

    #[test]
    #[ignore = "requires explicit permission to send one synthetic event to Sentry"]
    fn v717_explicit_synthetic_delivery() {
        assert_eq!(
            std::env::var("PROSECCO_VERIFY_SYNTHETIC").as_deref(),
            Ok("once")
        );
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("choice");
        set_at(&p, true).unwrap();
        let mut v = summary(
            &LastCrash::default(),
            &Hardware::default(),
            "standard",
            &settings::Values::new(),
        );
        v["environment"] = json!("verification");
        v["message"] = json!("Prosecco V7 synthetic crash reporting check");
        v["fingerprint"] = json!(["v717-synthetic-verification"]);
        send(&v, &p).unwrap();
    }
}
