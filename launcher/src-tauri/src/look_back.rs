//! After a drive: how it ran, what the player marked with F2, and at most
//! one step to try next. Reads what the engine left beside `settings.ini`.

use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    Reply, reply,
    settings::{self, SETTINGS, Values},
};

/// Play that long before the average means anything.
const ENOUGH: f64 = 180.0;
/// The steady rate a set should reach.
const WANTED: f64 = 30.0;

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
pub(crate) struct Stretch {
    pub seconds: f64,
    pub fps: f64,
}

/// `larp-gpu`'s `overlay::session::Record`, as far as it is used here.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default, rename_all(serialize = "camelCase"))]
pub(crate) struct Session {
    pub run: u32,
    pub started: u64,
    pub updated: u64,
    pub version: String,
    pub play: Stretch,
    pub city: Stretch,
    pub used_mb: f64,
    pub peak_mb: f64,
    pub line_mb: f64,
    pub over_share: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Moment {
    pub number: u64,
    pub at: u64,
    pub tag: Option<String>,
    pub says: Option<String>,
    /// The slowest frame of each second, oldest first.
    pub slowest_ms: Vec<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Advice {
    /// "speed" or "memory".
    pub why: &'static str,
    pub was: Values,
    pub change: Values,
}

#[derive(Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LookBack {
    pub session: Option<Session>,
    pub moments: Vec<Moment>,
    pub advice: Option<Advice>,
}

/// The end of a file that only ever grows, from its first whole line on.
fn tail(path: &Path, most: u64) -> String {
    let read = || -> std::io::Result<String> {
        let mut file = fs::File::open(path)?;
        let from = file.metadata()?.len().saturating_sub(most);
        file.seek(SeekFrom::Start(from))?;
        let mut bytes = Vec::new();
        file.take(most).read_to_end(&mut bytes)?;
        let text = String::from_utf8_lossy(&bytes).into_owned();
        Ok(if from > 0 { text.split_once('\n').map_or(String::new(), |(_, rest)| rest.into()) } else { text })
    };
    read().unwrap_or_default()
}

pub(crate) fn session(data: &Path) -> Option<Session> {
    serde_json::from_str(&tail(&settings::path(data).with_file_name("last-session.json"), 64 << 10)).ok()
}

/// The moments of `run` that were marked since it started. Process ids come
/// around again, so the time counts too.
pub(crate) fn moments(data: &Path, run: u32, since: u64) -> Vec<Moment> {
    let mut found = BTreeMap::<u64, Moment>::new();
    for line in tail(&settings::path(data).with_file_name("moments.jsonl"), 1 << 20).lines() {
        // A crash can cut the last line short.
        let Ok(line) = serde_json::from_str::<Value>(line) else { continue };
        let (Some(number), Some(at)) = (line["moment"].as_u64(), line["at"].as_u64()) else { continue };
        if line["run"].as_u64() != Some(run.into()) || at + 60 < since {
            continue;
        }
        let entry = found.entry(number).or_insert_with(|| Moment {
            number, at, tag: None, says: None, slowest_ms: Vec::new(),
        });
        if let Some(tag) = line["tag"].as_str() {
            entry.tag = Some(tag.into());
        } else {
            entry.at = at;
            entry.says = line["says"].as_str().map(str::to_owned);
            entry.slowest_ms = line["last_minute"]["slowest_ms"].as_array()
                .map(|all| all.iter().filter_map(Value::as_f64).collect()).unwrap_or_default();
        }
    }
    found.into_values().collect()
}

/// The choice one step lighter than `now`, in the setting's own order.
fn lighter(key: &str, now: Option<&String>) -> Option<(String, String)> {
    let order: &[&str] = match key {
        "upscaler_mode" => &["native", "ultra quality", "quality", "balanced", "performance"],
        "texture_detail" => &["full", "1 level down", "2 levels down"],
        "draw_scale" => &["100%", "90%", "80%", "70%", "60%", "50%"],
        _ => return None,
    };
    let now = now.map(String::as_str).filter(|v| *v != "default").unwrap_or(match key {
        "upscaler_mode" => "quality",
        _ => order[0],
    });
    let next = order.get(order.iter().position(|v| *v == now)? + 1)?;
    debug_assert!(SETTINGS.iter().any(|d| d.key == key && d.choices.iter().any(|c| c.text == *next)));
    Some((now.into(), (*next).into()))
}

/// One step, or none: under 30 real frames a second over three minutes of
/// play. Memory over the line for most of it is the likelier cause.
fn advise(session: &Session, values: &Values) -> Option<Advice> {
    if session.play.seconds < ENOUGH || session.play.fps >= WANTED {
        return None;
    }
    let memory = session.over_share > 0.5;
    let order: [(&str, &str); 3] = if memory {
        [("memory", "texture_detail"), ("speed", "upscaler_mode"), ("speed", "draw_scale")]
    } else {
        [("speed", "upscaler_mode"), ("speed", "draw_scale"), ("speed", "texture_detail")]
    };
    order.into_iter().find_map(|(why, key)| {
        if key == "upscaler_mode" && values.get("upscaler").is_some_and(|v| v == "off") {
            return None;
        }
        let (was, next) = lighter(key, values.get(key))?;
        let one = |value| Values::from([(key.to_owned(), value)]);
        Some(Advice { why, was: one(was), change: one(next) })
    })
}

pub(crate) fn read(data: &Path) -> anyhow::Result<LookBack> {
    let Some(session) = session(data) else { return Ok(LookBack::default()) };
    let advice = advise(&session, &settings::load(data)?);
    Ok(LookBack { moments: moments(data, session.run, session.started), session: Some(session), advice })
}

#[tauri::command]
pub(crate) async fn look_back(data_dir: std::path::PathBuf) -> Reply<LookBack> {
    tauri::async_runtime::spawn_blocking(move || reply(read(&data_dir))).await.map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn played(minutes: f64, fps: f64, over: f64) -> Session {
        Session { play: Stretch { seconds: minutes * 60.0, fps }, over_share: over, ..Default::default() }
    }

    fn values(pairs: &[(&str, &str)]) -> Values {
        pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
    }

    #[test]
    fn a_step_is_offered_only_after_enough_slow_play() {
        let now = values(&[("upscaler", "dlss"), ("upscaler_mode", "balanced"), ("texture_detail", "1 level down")]);
        assert_eq!(advise(&played(2.5, 20.0, 0.0), &now), None);
        // The first report from another card ran 6 minutes at 23.
        assert!(advise(&played(6.0, 23.0, 0.0), &now).is_some());
        assert_eq!(advise(&played(60.0, 30.0, 1.0), &now), None);
        let step = advise(&played(60.0, 24.0, 0.2), &now).unwrap();
        assert_eq!((step.why, step.was, step.change), ("speed", values(&[("upscaler_mode", "balanced")]),
            values(&[("upscaler_mode", "performance")])));
        let step = advise(&played(60.0, 24.0, 0.8), &now).unwrap();
        assert_eq!((step.why, step.change), ("memory", values(&[("texture_detail", "2 levels down")])));
    }

    #[test]
    fn the_steps_end_and_unset_values_mean_their_defaults() {
        let lowest = values(&[("upscaler_mode", "performance"), ("draw_scale", "50%"), ("texture_detail", "2 levels down")]);
        assert_eq!(advise(&played(60.0, 10.0, 0.9), &lowest), None);
        assert_eq!(advise(&played(60.0, 10.0, 0.0), &values(&[])).unwrap().change, values(&[("upscaler_mode", "balanced")]));
        let plain = values(&[("upscaler", "off")]);
        assert_eq!(advise(&played(60.0, 10.0, 0.0), &plain).unwrap().change, values(&[("draw_scale", "90%")]));
        // Every step is a choice the settings file takes.
        for (key, choices) in [("upscaler_mode", "native"), ("texture_detail", "full"), ("draw_scale", "100%")] {
            let mut now = choices.to_owned();
            while let Some((_, next)) = lighter(key, Some(&now)) {
                assert!(settings::rewrite("", &values(&[(key, &next)])).is_ok(), "{key} {next}");
                now = next;
            }
        }
    }

    #[test]
    fn moments_join_their_tags_and_leave_other_runs_and_torn_lines_out() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        let folder = settings::path(data).parent().unwrap().to_owned();
        fs::create_dir_all(&folder).unwrap();
        assert_eq!(read(data).unwrap(), LookBack::default());
        fs::write(folder.join("last-session.json"),
            r#"{"schema":1,"run":7,"started":1000,"updated":2000,"version":"6","play":{"seconds":700.0,"frames":1,"fps":29.0},
            "city":{"seconds":1.0,"frames":1,"fps":20.0},"used_mb":5050.0,"peak_mb":5200.0,"line_mb":4800.0,"over_share":0.75}"#).unwrap();
        fs::write(folder.join("moments.jsonl"), concat!(
            r#"{"moment":1,"run":7,"at":10,"tag":"Blurry"}"#, "\n",
            r#"{"moment":1,"run":7,"at":1500,"says":"Graphics memory is full.","last_minute":{"slowest_ms":[25.0,90.5]}}"#, "\n",
            r#"{"moment":1,"run":7,"at":1503,"tag":"Stutter"}"#, "\n",
            r#"{"moment":2,"run":8,"at":1600,"last_minute":{}}"#, "\n",
            r#"{"moment":3,"run":7,"at":17"#)).unwrap();
        let back = read(data).unwrap();
        assert_eq!(back.moments, [Moment {
            number: 1, at: 1500, tag: Some("Stutter".into()), says: Some("Graphics memory is full.".into()),
            slowest_ms: vec![25.0, 90.5],
        }]);
        assert_eq!(back.session.unwrap().used_mb, 5050.0);
        assert_eq!(back.advice.unwrap().why, "memory");
    }
}
