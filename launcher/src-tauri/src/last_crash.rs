//! The last start that ended badly, kept so its report can be copied later:
//! what happened, after how long, with which settings and what was changed
//! before it. This local report is never sent. Optional summaries use an independent field list.

use std::{collections::BTreeMap, fs, path::Path, sync::mpsc, thread, time::{Duration, SystemTime, UNIX_EPOCH}};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Config, Launcher, Reply, platform, process::card_loss::CardLoss, report, settings};

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct LastCrash {
    /// Unix seconds.
    pub at: u64,
    pub minutes: u64,
    pub code: Option<u32>,
    pub cause: String,
    pub module: Option<String>,
    /// The engine's own reason for stopping, without paths.
    pub said: Option<String>,
    /// It was about the graphics card.
    pub card: bool,
    /// The PCI vendor of the card it ran on.
    pub vendor: Option<u32>,
    /// What the engine's log says about losing the card.
    pub loss: Option<CardLoss>,
}

impl LastCrash {
    /// Windows' log is worth a look. Older launchers kept only the code.
    fn asks_nvidia(&self) -> bool {
        (self.card || matches!(self.code, Some(0x887A_0005..=0x887A_0007)))
            && self.vendor.is_none_or(|vendor| vendor == NVIDIA)
    }
}

const NVIDIA: u32 = 0x10DE;
/// Seconds either side of a crash that count as the same moment: the engine
/// takes a few to end, and the driver can write its entry late.
const NEAR: u64 = 60;
/// The clipboard only takes a report soon after the press.
const PATIENCE: Duration = Duration::from_millis(2500);
const FILE: &str = "last-crash.json";
/// Session folders kept in `logs`.
const SESSIONS: usize = 20;

pub(crate) fn keep(logs: &Path, crash: &LastCrash) -> anyhow::Result<()> {
    settings::atomic_write(&logs.join(FILE), &serde_json::to_vec_pretty(crash)?)
}

/// Our session folders, newest first.
fn sessions(logs: &Path) -> Vec<std::path::PathBuf> {
    let mut found: Vec<_> = fs::read_dir(logs).into_iter().flatten().flatten()
        .filter_map(|e| Some((e.file_name().to_str()?.strip_prefix("session-")?.parse::<u128>().ok()?, e.path())))
        .collect();
    found.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    found.into_iter().map(|(_, path)| path).collect()
}

/// Lets go of the oldest session folders. Only the files a start puts there
/// go; a folder with anything else in it stays.
pub(crate) fn prune(logs: &Path) {
    for old in sessions(logs).into_iter().skip(SESSIONS) {
        for name in ["options.json", "settings.ini", "launcher.log"] {
            let _ = fs::remove_file(old.join(name));
        }
        let _ = fs::remove_dir(old);
    }
}

/// Every choice a start went out with. Anything that could be a path or a
/// name is left out.
fn choices(session: &Path) -> Option<BTreeMap<String, String>> {
    let plain = |v: &str| v.len() <= 24 && v.chars().all(|c| c.is_ascii_alphanumeric() || " -.x%".contains(c));
    let options: BTreeMap<String, Value> = serde_json::from_slice(&fs::read(session.join("options.json")).ok()?).ok()?;
    let mut all: BTreeMap<_, _> = options.into_iter().filter_map(|(key, value)| {
        let value = match value {
            Value::String(text) => text,
            Value::Bool(on) => if on { "on" } else { "off" }.into(),
            Value::Null => "default".into(),
            other => other.to_string(),
        };
        plain(&value).then_some((key, value))
    }).collect();
    all.extend(settings::parse(&settings::read_optional(&session.join("settings.ini")).ok()?));
    Some(all)
}

/// What was changed last, and how many starts ago.
fn last_change(logs: &Path) -> Option<String> {
    let all: Vec<_> = sessions(logs).iter().filter_map(|s| choices(s)).collect();
    all.windows(2).enumerate().find_map(|(ago, pair)| {
        let (now, before) = (&pair[0], &pair[1]);
        let is = |of: &BTreeMap<String, String>, key: &str| of.get(key).map_or("default", String::as_str).to_owned();
        let mut keys: Vec<_> = now.keys().chain(before.keys()).collect();
        keys.sort_unstable();
        keys.dedup();
        let changed: Vec<_> = keys.into_iter()
            .filter(|key| is(now, key) != is(before, key))
            .map(|key| format!("{key} from {} to {}", is(before, key), is(now, key)))
            .collect();
        (!changed.is_empty()).then(|| {
            let when = match ago {
                0 => "for this start".to_owned(),
                1 => "one start earlier".to_owned(),
                n => format!("{n} starts earlier"),
            };
            format!("{} ({when})", changed.join(", "))
        })
    })
}

/// `found`: the numbers of NVIDIA's entries; `None` if the log starts later.
fn windows_says(found: Result<Option<Vec<u16>>, String>, since: u64) -> String {
    let answer = match found {
        Ok(Some(events)) if !events.is_empty() => {
            let mut counts = BTreeMap::<u16, usize>::new();
            for event in events {
                *counts.entry(event).or_default() += 1;
            }
            let events: Vec<_> = counts.into_iter()
                .map(|(event, n)| if n > 1 { format!("{event} x{n}") } else { event.to_string() })
                .collect();
            format!("yes (event {})", events.join(", "))
        }
        Ok(Some(_)) if since < NEAR => format!("not yet, looked {since} s after it"),
        Ok(Some(_)) => "no".into(),
        Ok(None) => "can't tell, the log no longer goes back that far".into(),
        Err(why) => format!("can't tell ({why})"),
    };
    format!("NVIDIA error in Windows' log at the crash time: {answer}")
}

/// Asks Windows, but never holds a report up for it.
fn ask_windows(at: u64) -> String {
    let (tell, told) = mpsc::channel();
    thread::spawn(move || {
        let found = platform::nvidia_events(at.saturating_sub(NEAR), at.saturating_add(NEAR), PATIENCE);
        // Only the code: Windows' own text is in the player's language.
        let _ = tell.send(found.map_err(|error| error.code().to_string()));
    });
    let found = told.recv_timeout(PATIENCE).unwrap_or_else(|_| Err("no answer in time".into()));
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    windows_says(found, now.saturating_sub(at))
}

fn lines(logs: &Path, ask: impl FnOnce(u64) -> String) -> String {
    let Some(crash) = fs::read(logs.join(FILE)).ok()
        .and_then(|text| serde_json::from_slice::<LastCrash>(&text).ok())
    else {
        return "No crash recorded.".into();
    };
    let mut out = vec![format!(
        "Crash: {}, after {} min",
        crash.code.map_or_else(|| "no error code".into(), |code| format!("error {code:#010X}").replace("0X", "0x")),
        crash.minutes,
    )];
    if !crash.cause.is_empty() {
        out.push(format!("Likely cause: {}", crash.cause));
    }
    let asks = crash.asks_nvidia();
    out.extend(crash.said.map(|said| format!("It said: {said}")));
    out.extend(crash.module.map(|m| format!("In: {m}")));
    out.extend(crash.loss.iter().flat_map(CardLoss::lines));
    out.extend(asks.then(|| ask(crash.at)));
    out.push(format!("Last change: {}", last_change(logs).unwrap_or_else(|| "none on record".into())));
    out.join("\n")
}

#[tauri::command]
pub(crate) async fn crash_report(state: tauri::State<'_, Launcher>, config: Config) -> Reply<String> {
    let logs = state.base.join("logs");
    // Both at once: the wait for Windows' log is not added to the other.
    let crash = tauri::async_runtime::spawn_blocking(move || lines(&logs, ask_windows));
    let drive = report::drive_report(config).await?;
    Ok(format!("{}\n{drive}", crash.await.map_err(|e| e.to_string())?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(logs: &Path, at: u32, options: Value, ini: &str) {
        let folder = logs.join(format!("session-{at}"));
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("options.json"), options.to_string()).unwrap();
        fs::write(folder.join("settings.ini"), ini).unwrap();
    }

    #[test]
    fn a_crash_report_names_the_code_the_time_and_the_last_change() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path();
        assert_eq!(lines(logs, |_| unreachable!()), "No crash recorded.");
        session(logs, 1, serde_json::json!({"beerMode": "beer"}), "draw_scale = 50%");
        session(logs, 2, serde_json::json!({"beerMode": "plus", "mfgUnlocker": r"C:\Users\someone"}), "draw_scale = 70%");
        session(logs, 3, serde_json::json!({"beerMode": "plus"}), "draw_scale = 70%");
        keep(logs, &LastCrash {
            at: 1, minutes: 42, code: Some(0x887A_0005), cause: "The graphics device stopped responding.".into(), module: None, said: Some("No memory left".into()),
            ..Default::default()
        }).unwrap();
        assert_eq!(lines(logs, |at| format!("Windows was asked about {at}")).lines().collect::<Vec<_>>(), [
            "Crash: error 0x887A0005, after 42 min",
            "Likely cause: The graphics device stopped responding.",
            "It said: No memory left",
            "Windows was asked about 1",
            "Last change: beerMode from beer to plus, draw_scale from 50% to 70% (one start earlier)",
        ]);
    }

    #[test]
    fn windows_is_asked_only_about_an_nvidia_card_that_was_lost() {
        let asked = |code: u32, card, vendor| LastCrash { code: Some(code), card, vendor, ..Default::default() }.asks_nvidia();
        assert!(asked(0x887A_0005, true, Some(NVIDIA)));
        // The Direct3D start that failed, and a record of an older launcher.
        assert!(asked(1, true, Some(NVIDIA)));
        assert!(asked(0x887A_0006, false, None));
        assert!(!asked(0x887A_0005, true, Some(0x1002)));
        assert!(!asked(0xC000_0005, false, None));
        let old: LastCrash = serde_json::from_str(r#"{"at":1,"minutes":2,"code":2289696773,"cause":"","module":null,"said":null}"#).unwrap();
        assert!(old.asks_nvidia() && old.loss.is_none());
    }

    #[test]
    fn windows_answer_is_yes_no_or_cant_tell() {
        let says = |found, since| windows_says(found, since).split_once(": ").unwrap().1.to_owned();
        assert_eq!(says(Ok(Some(vec![153, 13, 153])), 5), "yes (event 13, 153 x2)");
        assert_eq!(says(Ok(Some(vec![])), 300), "no");
        assert_eq!(says(Ok(Some(vec![])), 12), "not yet, looked 12 s after it");
        assert_eq!(says(Ok(None), 300), "can't tell, the log no longer goes back that far");
        assert_eq!(says(Err("0x80070005".into()), 300), "can't tell (0x80070005)");
    }

    #[test]
    fn old_sessions_go_and_other_files_stay() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path();
        for at in 0..25 {
            session(logs, at, serde_json::json!({}), "");
        }
        fs::write(logs.join("session-0").join("mine.txt"), "x").unwrap();
        fs::create_dir(logs.join("session-notes")).unwrap();
        prune(logs);
        assert_eq!(sessions(logs).len(), SESSIONS + 1);
        assert!(logs.join("session-24").join("options.json").is_file());
        assert!(logs.join("session-0").join("mine.txt").is_file());
        assert!(!logs.join("session-1").exists() && logs.join("session-notes").is_dir());
    }
}
