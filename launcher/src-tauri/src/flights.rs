//! Launcher inputs and archived results for benchmark runs.
//!
//! Drive and Fly take a private copy of the saves and settings. Record uses the active profile.
use std::collections::HashSet;
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::{AppHandle, State};

use crate::config::Config;
use crate::{Launcher, Reply, reply, settings};

/// Results shown, the newest ones.
const SHOWN: usize = 40;

#[derive(Clone, Debug)]
struct SaveCopy(Arc<tempfile::TempDir>);

impl PartialEq for SaveCopy {
    fn eq(&self, other: &Self) -> bool {
        self.0.path() == other.0.path()
    }
}

/// For one start only, never saved.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Flight {
    record: bool,
    route: PathBuf,
    results: PathBuf,
    progress: PathBuf,
    _save_copy: Option<SaveCopy>,
    about: String,
    trial: Trial,
}

/// How one flight differs from the settings in force. What is a setting has been changed in the config, or stands
/// in `changes`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Trial {
    /// What the list calls it; none for a flight by itself.
    name: Option<String>,
    /// The same for all flights of one row of trials.
    row: Option<u64>,
    /// The game's own shaders in place of the rewritten ones.
    original_shaders: bool,
    /// Shadow maps made smaller by compute, as before.
    computed_shadows: bool,
    /// Textures made ahead of need though the card is over its target, as 6.0.0 to 6.2.1 do.
    early_textures: bool,
    #[serde(default)]
    drive: bool,
    #[serde(default)] npc: bool,
    #[serde(default)] night: bool,
    #[serde(default)] rain: bool,
    #[serde(default)] warm: bool,
    changes: settings::Values,
}

impl Flight {
    pub(crate) fn npc_directory(&self, base:&Path)->Result<Option<PathBuf>>{
        if self.record || !self.trial.drive || !self.trial.npc {return Ok(None)}
        use sha2::{Digest,Sha256};
        let dir=base.join("benchmark").join("npc");
        plain_path(&dir)?;
        for (name,pin) in [("ViceHook.dll","81faa8379dff5af0fbd7de00aa120a9d9850e8a6c6912f29d3ba2862ac433adc"),("Road623.asi","8e86524b30e01e85e7de3ccff4dd60885993d0432d43ef27906e8376c637ec3f")]{
            let path=dir.join(name);
            ensure!(plain_file(&path) && format!("{:x}",Sha256::digest(fs::read(path)?))==pin,"Missing or changed NPC driver files");
        }
        for file in fs::read_dir(&dir)?{
            let entry=file?;
            let p=entry.path();
            let ext=p.extension().and_then(|s|s.to_str()).unwrap_or("").to_ascii_lowercase();
            ensure!(!matches!(ext.as_str(),"dll"|"asi")||matches!(entry.file_name().to_str(),Some("ViceHook.dll"|"Road623.asi")),"Unexpected benchmark plugin");
        }
        Ok(Some(dir))
    }

    pub(crate) fn tell(&self, child: &mut Command) {
        let mode = if self.record { "record" } else if self.trial.drive { "drive" } else { "fly" };
        child
            .env("PROSECCO_FLIGHT", mode)
            .env("PROSECCO_FLIGHT_ROUTE", &self.route)
            .env("PROSECCO_FLIGHT_RESULTS", &self.results)
            .env("PROSECCO_FLIGHT_ABOUT", &self.about)
            .env("PROSECCO_FLIGHT_PROGRESS", &self.progress);
        if !self.record {
            if self.trial.drive && self.trial.npc {child.env("PROSECCO_BENCH_NPC","1");}
            if self.trial.warm && self.trial.npc && self.trial.drive {child.env("PROSECCO_BENCH_WARM","1");}
            if self.trial.night {child.env("PROSECCO_BENCH_NIGHT","1");}
            if self.trial.rain {child.env("PROSECCO_BENCH_RAIN","1");}
        }
        if let Some(save) = &self._save_copy {
            child.env("PROSECCO_FLIGHT_COPY", save.0.path());
        }
        if self.trial.original_shaders {
            child.env("PROSECCO_EVEN_BETTER", "0");
        }
        if self.trial.computed_shadows {
            child.env("PROSECCO_DRAWN_SHADOWS", "0");
        }
        if self.trial.early_textures {
            child.env("PROSECCO_EARLY_FITS", "0");
        }
    }
}

fn folder(data: &Path) -> PathBuf {
    data.join("benchmark")
}

fn reparse(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

/// Missing suffixes are allowed. Every existing component must be a direct path.
fn plain_path(path: &Path) -> Result<()> {
    ensure!(path.is_absolute(), "Choose an absolute benchmark path.");
    ensure!(!path.components().any(|part| matches!(part, std::path::Component::ParentDir)),
        "A benchmark path cannot contain a parent directory.");
    let components: Vec<_> = path.ancestors().filter(|item| item.parent().is_some()).collect();
    for component in components.into_iter().rev() {
        match fs::symlink_metadata(component) {
            Ok(metadata) => ensure!(!reparse(&metadata), "A benchmark path cannot use links or junctions."),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn plain_file(path: &Path) -> bool {
    plain_path(path).is_ok() && fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file())
}

fn runs(data: &Path) -> PathBuf {
    folder(data).join("runs")
}

fn run_files(data: &Path, name: &str) -> Vec<PathBuf> {
    let runs = runs(data);
    if plain_path(&runs).is_err() {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(runs) else { return Vec::new() };
    let mut files: Vec<_> = entries.flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("run-"))
        .map(|entry| entry.path().join(name))
        .filter(|file| plain_file(file))
        .collect();
    files.sort_unstable_by(|a, b| b.cmp(a));
    files
}

/// A locally recorded route or the bundled route.
fn route(config: &Config) -> Option<PathBuf> {
    run_files(&config.paths.data_dir, "route.txt").into_iter().next().or_else(|| {
        let beside = config.paths.larp_exe.parent().map(folder);
        [Some(folder(&config.paths.data_dir)), beside].into_iter().flatten()
            .map(|f| f.join("route.txt")).find(|f| plain_file(f))
    })
}

/// What sets one flight apart from another, for the list.
fn about(config: &Config, mut values: settings::Values, trial: &Trial) -> Value {
    values.extend(trial.changes.clone());
    let launch = &config.launch;
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "set": config.active_profile,
        "launch": {
            "beerMode": launch.beer_mode,
            "autoDraw": launch.auto_draw,
            "cardTimes": launch.card_times,
            "shadowTrace": launch.shadow_trace,
            "dynamicSun": values.get("dynamic_sun").is_some_and(|v| v=="on"),
            "xeMfg": launch.xe_mfg,
            "console": launch.console,
        },
        "trial": trial.name,
        "row": trial.row,
        "originalShaders": trial.original_shaders,
        "computedShadows": trial.computed_shadows,
        "earlyTextures": trial.early_textures,
        "drive": trial.drive,
        "warm":trial.warm, "fullDriveReplay": trial.npc, "spectator":trial.npc, "npc": trial.npc, "night":trial.night, "rain":trial.rain,
        "values": values,
    })
}

/// Old copies of saves, and what is no part of a profile.
fn left_out(name: &str) -> bool {
    name == "benchmark" || name.starts_with("saves-backup-") || name.contains(" - Copy")
}

fn copy_folder(from: &Path, to: &Path) -> Result<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name();
        let metadata = fs::symlink_metadata(entry.path())?;
        if left_out(&name.to_string_lossy()) || reparse(&metadata) {
            continue;
        }
        let destination = to.join(name);
        if metadata.is_dir() {
            fs::create_dir(&destination)?;
            copy_folder(&entry.path(), &destination)?;
        } else if metadata.is_file() {
            let mut input = fs::File::open(entry.path())?;
            let mut output = fs::File::create_new(destination)?;
            std::io::copy(&mut input, &mut output)?;
        }
    }
    Ok(())
}

/// The config of this one start: a flight works on a copy of the saves, a recording is an ordinary drive.
fn prepare(mut config: Config, record: bool, trial: Trial) -> Result<Config> {
    let data = config.paths.data_dir.clone();
    plain_path(&data)?;
    plain_path(&settings::path(&data))?;
    let own = folder(&data);
    let archive = runs(&data);
    plain_path(&archive)?;
    fs::create_dir_all(&archive).context("Making the folder for the benchmark")?;
    let trial = if record || trial.drive {
        Trial {
            drive: !record,
            warm: !record && trial.warm, npc: !record && trial.npc, night: !record && trial.night, rain: !record && trial.rain,
            computed_shadows: config.launch.bench_computed_shadows,
            early_textures: config.launch.bench_early_textures,
            ..Trial::default()
        }
    } else {
        trial
    };
    let mut trial=trial;
    trial.npc &= trial.drive;
    trial.warm &= trial.npc;
    let about = about(&config, settings::load(&data)?, &trial).to_string();
    let replay = if !record {
        Some(route(&config).context("There is no route yet. Record one first.")?)
    } else {
        None
    };
    let save_copy = if record {
        None
    } else {
        let cache = &config.paths.cache_dir;
        plain_path(cache)?;
        fs::create_dir_all(cache)?;
        ensure!(!cache.canonicalize()?.starts_with(data.canonicalize()?),
            "The benchmark copy needs a cache folder outside the active profile.");
        let copy = tempfile::Builder::new().prefix("benchmark-data-").tempdir_in(cache)?;
        copy_folder(&data, copy.path()).context("Copying your saves for the flight")?;
        config.paths.data_dir = copy.path().to_owned();
        Some(SaveCopy(Arc::new(copy)))
    };
    let progress = own.join("progress.json");
    plain_path(&progress)?;
    match fs::remove_file(&progress) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("Clearing stale benchmark progress"),
    }
    let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_nanos();
    let run = tempfile::Builder::new().prefix(&format!("run-{time:020}-")).tempdir_in(archive)?.keep();
    config.launch.flight = Some(Flight {
        record,
        route: replay.unwrap_or_else(|| run.join("route.txt")),
        results: run.join("results.jsonl"),
        progress,
        _save_copy: save_copy,
        about,
        trial,
    });
    Ok(config)
}

#[tauri::command]
pub(crate) async fn start_flight(
    app: AppHandle,
    state: State<'_, Launcher>,
    config: Config,
    record: bool,
    trial: Trial,
) -> Reply<()> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::guarded_start(&state, Some(config), |config| {
            let changes = if record || trial.drive { Default::default() } else { trial.changes.clone() };
            let config = reply(prepare(config, record, trial))?;
            reply(state.runner.start(app, &state.base, config, crate::process::Kind::Play, changes, false))
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Debug, PartialEq, Serialize)]
pub(crate) struct Flights {
    /// When the route was recorded, in seconds since 1970; none without one.
    route: Option<u64>,
    /// The newest first, as the game wrote them.
    results: Vec<Value>,
    progress: Option<Value>,
}

fn result_rows(path: &Path, committed_only: bool) -> Vec<Value> {
    let Ok(file) = fs::File::open(path) else { return Vec::new() };
    let mut reader = BufReader::new(file);
    let mut rows = Vec::new();
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) if committed_only && !line.ends_with(b"\n") => break,
            Ok(_) => {
                if let Ok(value) = serde_json::from_slice::<Value>(&line)
                    && value.is_object()
                {
                    rows.push(value);
                }
            }
        }
    }
    rows
}

fn progress(data: &Path) -> Option<Value> {
    const MAX_BYTES: u64 = 32 * 1024;
    const MAX_AGE: Duration = Duration::from_secs(30);
    let path = folder(data).join("progress.json");
    if !plain_file(&path) {
        return None;
    }
    let file = fs::File::open(path).ok()?;
    let metadata = file.metadata().ok()?;
    if metadata.len() > MAX_BYTES || metadata.modified().ok()?.elapsed().ok()? > MAX_AGE {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_BYTES {
        return None;
    }
    serde_json::from_slice::<Value>(&bytes).ok().filter(Value::is_object)
}

fn read(config: &Config) -> Flights {
    let data = &config.paths.data_dir;
    let written = |file: PathBuf| {
        let at = fs::metadata(file).ok()?.modified().ok()?;
        Some(at.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs())
    };
    let mut results = Vec::new();
    let mut seen = HashSet::new();
    let legacy = folder(data).join("results.jsonl");
    let streams = run_files(data, "results.jsonl").into_iter().map(|file| (file, true))
        .chain(plain_file(&legacy).then_some((legacy, false)));
    'streams: for (file, committed_only) in streams {
        for row in result_rows(&file, committed_only).into_iter().rev() {
            if let Some(id) = row.get("runId") {
                let Some(id) = id.as_str().filter(|id| !id.is_empty()) else { continue };
                if !row.get("partial").is_some_and(Value::is_boolean) || !seen.insert(id.to_owned()) {
                    continue;
                }
            }
            results.push(row);
            if results.len() == SHOWN {
                break 'streams;
            }
        }
    }
    Flights { route: route(config).and_then(written), results, progress: progress(data) }
}

#[tauri::command]
pub(crate) async fn flights(config: Config) -> Reply<Flights> {
    tauri::async_runtime::spawn_blocking(move || read(&config)).await.map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready() -> (tempfile::TempDir, Config) {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.paths.data_dir = tmp.path().join("data");
        config.paths.cache_dir = tmp.path().join("cache");
        config.paths.larp_exe = tmp.path().join("app").join("prosecco.exe");
        let saves = config.paths.data_dir.join("7952987A").join("saves");
        fs::create_dir_all(&saves).unwrap();
        fs::write(saves.join("one"), "mine").unwrap();
        fs::create_dir_all(config.paths.data_dir.join("saves-backup-1")).unwrap();
        (tmp, config)
    }

    #[test]
    fn a_flight_works_on_a_copy_and_needs_a_route() {
        let (_tmp, config) = ready();
        assert!(prepare(config.clone(), false, Trial::default()).is_err());
        let own = folder(&config.paths.data_dir);
        fs::write(own.join("route.txt"), "stretch a").unwrap();
        for _ in 0..2 {
            let flown = prepare(config.clone(), false, Trial { original_shaders: true, ..Trial::default() }).unwrap();
            let copy = flown.paths.data_dir.clone();
            assert!(copy.starts_with(&config.paths.cache_dir));
            assert_eq!(fs::read_to_string(copy.join("7952987A/saves/one")).unwrap(), "mine");
            assert!(!copy.join("saves-backup-1").exists() && !copy.join("benchmark").exists());
            // What the flight did is gone at the next one.
            fs::write(copy.join("7952987A/saves/one"), "changed").unwrap();
            let flight = flown.launch.flight.unwrap();
            assert_eq!(flight.route, own.join("route.txt"));
            assert!(flight.results.starts_with(own.join("runs")));
        }
        assert_eq!(fs::read_to_string(config.paths.data_dir.join("7952987A/saves/one")).unwrap(), "mine");
    }

    #[test]
    fn a_recording_is_an_ordinary_drive() {
        let (_tmp, config) = ready();
        let previous = folder(&config.paths.data_dir).join("route.txt");
        fs::create_dir_all(previous.parent().unwrap()).unwrap();
        fs::write(&previous, "previous route").unwrap();
        let drive = prepare(config.clone(), true, Trial { original_shaders: true, ..Trial::default() }).unwrap();
        assert_eq!(drive.paths, config.paths);
        let mut child = Command::new("prosecco");
        let flight = drive.launch.flight.unwrap();
        assert_eq!(route(&config), Some(previous.clone()));
        fs::write(&flight.route, "new recorded route").unwrap();
        assert_eq!(route(&config), Some(flight.route.clone()));
        assert_eq!(fs::read_to_string(previous).unwrap(), "previous route");
        flight.tell(&mut child);
        let told: Vec<_> = child.get_envs().map(|(k, v)| (k.to_str().unwrap(), v.unwrap().to_owned())).collect();
        assert_eq!(told.len(), 5, "{told:?}");
        assert_eq!(told[0], ("PROSECCO_FLIGHT", "record".into()));
    }

    #[test]
    fn road_profile_comparisons_do_not_leak_into_camera_or_ordinary_play() {
        let (_tmp, mut config) = ready();
        fs::create_dir_all(folder(&config.paths.data_dir)).unwrap();
        fs::write(folder(&config.paths.data_dir).join("route.txt"), "stretch a").unwrap();
        for (shadows, early) in [(true,false),(false,true),(false,false)] {
            config.launch.bench_computed_shadows = shadows;
            config.launch.bench_early_textures = early;
            assert!(config.launch.flight.is_none());
            for (record,drive) in [(false,false),(false,true),(true,false)] {
                let start = prepare(config.clone(),record,Trial{drive,..Trial::default()}).unwrap();
                let request = start.launch.flight.unwrap();
                let mut command = Command::new("unused");
                request.tell(&mut command);
                for (key,on) in [("PROSECCO_DRAWN_SHADOWS",shadows),("PROSECCO_EARLY_FITS",early)] {
                    let set = command.get_envs().any(|(k,v)|k==key && v==Some("0".as_ref()));
                    assert_eq!(set, (record || drive) && on);
                }
            }
        }
    }

    #[test]
    fn npc_weather_modes_are_isolated() {
        let (_dir, config) = ready();
        for bits in 0..16 {
            let t=Trial{drive:true,warm:bits&8!=0,npc:bits&1!=0,night:bits&2!=0,rain:bits&4!=0,..Trial::default()};
            let folder=folder(&config.paths.data_dir);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("route.txt"),"stretch a").unwrap();
            for record in [true,false] {
                let flight=prepare(config.clone(),record,t.clone()).unwrap().launch.flight.unwrap();
                let meta: Value = serde_json::from_str(&flight.about).unwrap();
                assert_eq!(meta["fullDriveReplay"], !record && t.npc);
                assert_eq!(meta["warm"], !record && t.npc && t.warm);
                let mut cmd=Command::new("noop");flight.tell(&mut cmd);
                assert_eq!(cmd.get_envs().any(|(k,_)| k=="PROSECCO_BENCH_WARM"), !record && t.npc && t.warm);
                for (i,key) in ["PROSECCO_BENCH_NPC","PROSECCO_BENCH_NIGHT","PROSECCO_BENCH_RAIN"].iter().enumerate(){
                    assert_eq!(cmd.get_envs().any(|(k,_)| k==*key),!record && bits & (1<<i)!=0);
                }
                if !record && t.npc {assert!(flight.npc_directory(&folder).is_err());}
            }
        }
    }

    #[test]
    fn a_trial_tells_the_game_and_the_list_what_is_different() {
        let (_tmp, config) = ready();
        fs::create_dir_all(folder(&config.paths.data_dir)).unwrap();
        fs::write(folder(&config.paths.data_dir).join("route.txt"), "").unwrap();
        let trial: Trial = serde_json::from_str(
            r#"{"name":"x","row":7,"originalShaders":true,"computedShadows":true,"earlyTextures":true,"changes":{"upscaler_mode":"balanced"}}"#).unwrap();
        let flight = prepare(config, false, trial).unwrap().launch.flight.unwrap();
        let about: Value = serde_json::from_str(&flight.about).unwrap();
        assert_eq!((&about["trial"], &about["row"], &about["values"]["upscaler_mode"]), (&json!("x"), &json!(7), &json!("balanced")));
        let mut child = Command::new("prosecco");
        child.env("PROSECCO_EVEN_BETTER", "3").env("PROSECCO_DRAWN_SHADOWS", "1");
        flight.tell(&mut child);
        for key in ["PROSECCO_EVEN_BETTER", "PROSECCO_DRAWN_SHADOWS", "PROSECCO_EARLY_FITS"] {
            assert!(child.get_envs().any(|(k, v)| k == key && v == Some("0".as_ref())), "{key}");
        }
    }

    #[test]
    fn a_flight_is_never_saved_with_the_settings() {
        let (_tmp, config) = ready();
        let drive = prepare(config, true, Trial::default()).unwrap();
        assert!(!serde_json::to_string(&drive).unwrap().contains("flight"));
    }

    #[test]
    fn results_come_newest_first_without_torn_lines() {
        let (_tmp, config) = ready();
        let own = folder(&config.paths.data_dir);
        fs::create_dir_all(&own).unwrap();
        assert_eq!(read(&config), Flights { route: None, results: Vec::new(), progress: None });
        fs::write(own.join("results.jsonl"), "{\"when\":1}\n{\"when\":2}\n{\"wh").unwrap();
        assert_eq!(read(&config).results, [json!({"when": 2}), json!({"when": 1})]);
    }

    #[test]
    fn drive_requires_a_route_and_clears_stale_progress_without_changing_settings() {
        let (_tmp, config) = ready();
        let own = folder(&config.paths.data_dir);
        fs::create_dir_all(&own).unwrap();
        let progress = own.join("progress.json");
        fs::write(&progress, r#"{"section":1}"#).unwrap();
        assert_eq!(read(&config).progress, Some(json!({"section": 1})));
        assert!(prepare(config.clone(), false, Trial { drive: true, ..Default::default() }).is_err());
        fs::write(own.join("route.txt"), "existing route").unwrap();
        let flown = prepare(config.clone(), false, Trial {
            drive: true,
            original_shaders: true,
            changes: serde_json::from_value(json!({"upscaler_mode":"balanced"})).unwrap(),
            ..Default::default()
        }).unwrap();
        assert!(!progress.exists());
        let flight = flown.launch.flight.unwrap();
        assert_eq!(flight.route, own.join("route.txt"));
        assert_ne!(flown.paths.data_dir, config.paths.data_dir);
        assert!(flown.paths.data_dir.join("7952987A/saves/one").is_file());
        assert!(flight.trial.changes.is_empty());
        assert!(!flight.trial.original_shaders);
        let mut child = Command::new("prosecco");
        flight.tell(&mut child);
        assert!(child.get_envs().any(|(key, value)| key == "PROSECCO_FLIGHT" && value == Some("drive".as_ref())));
        assert!(child.get_envs().any(|(key, value)| key == "PROSECCO_FLIGHT_PROGRESS" && value == Some(progress.as_os_str())));
    }

    #[test]
    fn cumulative_results_keep_only_the_latest_committed_snapshot_per_run() {
        let (_tmp, config) = ready();
        let archive = runs(&config.paths.data_dir);
        let run = archive.join("run-001");
        fs::create_dir_all(&run).unwrap();
        fs::write(archive.parent().unwrap().join("results.jsonl"), "{\"when\":1}\n").unwrap();
        fs::write(run.join("results.jsonl"), concat!(
            "{\"runId\":\"one\",\"partial\":true,\"when\":2}\n",
            "{\"runId\":\"one\",\"partial\":false,\"when\":3}\n",
            "{\"runId\":\"one\",\"partial\":true,\"when\":4}"
        )).unwrap();
        assert_eq!(read(&config).results, [json!({"runId":"one","partial":false,"when":3}), json!({"when":1})]);
    }
}
