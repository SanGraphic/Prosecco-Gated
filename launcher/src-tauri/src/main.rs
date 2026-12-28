#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod adaptive;
mod anr;
mod bindings;
mod budget;
mod config;
mod cpu;
mod diagnostics;
mod first_run;
mod fit;
mod flights;
mod hardware;
mod instance;
mod last_crash;
mod crash_sharing;
mod look_back;
mod report;
mod mods;
mod pcsetup;
mod platform;
mod process;
mod processor;
mod profiles;
mod quick_play;
mod readiness;
mod runtimes;
mod save_import;
mod settings;
mod shortcut;
mod speed;
mod updater;
mod window_state;

#[cfg(test)]
mod tests_contract;

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use config::{Config, LaunchOptions, validate_path};
use serde::Serialize;
use settings::Values;
use tauri::{AppHandle, Manager, State, WindowEvent, async_runtime};

#[derive(Clone)]
struct Launcher {
    fresh_install: bool,
    base: PathBuf,
    operations: Arc<Mutex<()>>,
    runtime_batch: Arc<Mutex<(u64, Option<runtimes::InstallBatch>)>>,
    auto_runtime: Arc<(Mutex<usize>, Condvar)>,
    pc_checks: Arc<Mutex<()>>,
    settings_io: Arc<Mutex<bool>>,
    session: Arc<Mutex<quick_play::Session>>,
    runner: process::Runner,
}

impl Launcher {
    fn new(base: PathBuf) -> Self {
        Self {
            fresh_install: first_run::no_config(&base.join("launcher-config.json")),
            base,
            operations: Arc::default(),
            runtime_batch: Arc::default(),
            auto_runtime: Arc::default(),
            pc_checks: Arc::default(),
            settings_io: Arc::default(),
            session: Arc::default(),
            runner: process::Runner::default(),
        }
    }
}

struct AutoRuntimeGuard {
    state: Arc<(Mutex<usize>, Condvar)>,
}

impl AutoRuntimeGuard {
    fn enter(state: &Arc<(Mutex<usize>, Condvar)>) -> Self {
        let mut active = state.0.lock().unwrap_or_else(|e| e.into_inner());
        *active += 1;
        Self { state: Arc::clone(state) }
    }
}

impl Drop for AutoRuntimeGuard {
    fn drop(&mut self) {
        let mut active = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        *active = active.saturating_sub(1);
        if *active == 0 {
            self.state.1.notify_all();
        }
    }
}

fn cancel_and_wait_automatic_runtimes(state: &Launcher, timeout: Duration) -> Reply<()> {
    {
        let mut current = state.runtime_batch.lock().unwrap_or_else(|e| e.into_inner());
        if current.1.as_ref().is_some_and(|lease| lease.automatic)
            && let Some(active) = current.1.take()
        {
            active.cancel();
        }
    }
    let deadline = Instant::now() + timeout;
    let mut active = state.auto_runtime.0.lock().unwrap_or_else(|e| e.into_inner());
    while *active > 0 {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Err("Runtimes are still finishing installation. Try Play again in a moment.".into());
        };
        let (guard, wait) = state.auto_runtime.1.wait_timeout(active, remaining).unwrap_or_else(|e| e.into_inner());
        active = guard;
        if wait.timed_out() && *active > 0 {
            return Err("Runtimes are still finishing installation. Try Play again in a moment.".into());
        }
    }
    Ok(())
}

type Reply<T> = std::result::Result<T, String>;

fn reply<T>(result: Result<T>) -> Reply<T> {
    result.map_err(|error| format!("{error:#}"))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Bootstrap {
    platform: platform::Capabilities,
    first_run: bool,
    app_version: String,
    system_language: Option<String>,
    config: Config,
    config_path: PathBuf,
    default_launch: LaunchOptions,
    single_key_actions: &'static [&'static str],
    definitions: Vec<settings::Definition>,
    notice: Option<String>,
    startup_status: Option<serde_json::Value>,
}

#[tauri::command]
async fn bootstrap(state: State<'_, Launcher>) -> Reply<Bootstrap> {
    let state = state.inner().clone();
    async_runtime::spawn_blocking(move || load_bootstrap(&state))
        .await
        .map_err(|error| error.to_string())?
}

fn load_bootstrap(state: &Launcher) -> Reply<Bootstrap> {
    load_when_available(state, || {})
}

fn load_when_available(state: &Launcher, waiting: impl FnOnce()) -> Reply<Bootstrap> {
    // A reload during an update must not persist migrations. If the update
    // fails, resume bootstrap after rollback instead of leaving an unwired UI.
    let _settings = match settings_write(&state.settings_io) {
        Ok(guard) => guard,
        Err(_) => {
            waiting();
            let _operation = state.operations.lock().unwrap();
            settings_write(&state.settings_io)?
        }
    };
    let config_path = state.base.join("launcher-config.json");
    let first_run = first_run::no_config(&config_path);
    let (config, notice) = match Config::load(&state.base) {
        Ok(config) => (config, None),
        Err(error) => (Config::initial(&state.base), Some(format!("{error:#}"))),
    };
    Ok(Bootstrap {
        platform: platform::capabilities(&state.base, &config),
        first_run: first_run && notice.is_none(),
        app_version: updater::CURRENT_VERSION.to_owned(),
        system_language: config::system_language(),
        config,
        config_path,
        default_launch: LaunchOptions::default(),
        single_key_actions: bindings::SINGLE_KEY_ACTIONS,
        definitions: settings::definitions(),
        notice,
        startup_status: state.session.lock().unwrap().take_status(),
    })
}

// Expose only the one memory-policy decision inherited by native Play.
// Keep the hardware snapshot and the recommendation used for seeding intact.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FitHardware {
    #[serde(flatten)]
    hardware: hardware::Hardware,
    adaptive_vram_47: bool,
}

#[tauri::command]
async fn hardware_info() -> Reply<FitHardware> {
    async_runtime::spawn_blocking(|| {
        let mut hw = hardware::detect();
        hw.recommendation = adaptive::recommend(&hw);
        FitHardware {
            hardware: hw,
            adaptive_vram_47: std::env::var_os("PROSECCO_ADAPTIVE_47")
                .is_none_or(|value| value == "1"),
        }
    }).await.map_err(|e| e.to_string())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HowFull {
    needs_gb: f32,
    budget_gb: f32,
    line_gb: f32,
    vram_gb: f32,
    verdict: &'static str,
}

/// How much graphics memory these settings ask for, by the engine's own model.
#[tauri::command]
async fn how_full(config: Config, values: Values) -> Reply<HowFull> {
    static CARD: std::sync::OnceLock<hardware::Hardware> = std::sync::OnceLock::new();
    async_runtime::spawn_blocking(move || {
        let fit = budget::estimate(CARD.get_or_init(hardware::detect), &config, &values);
        let line_gb = fit::safe_gb(fit.budget_gb);
        HowFull {
            needs_gb: fit.estimated_gb,
            budget_gb: fit.budget_gb,
            line_gb,
            vram_gb: fit.total_vram_gb,
            verdict: fit::verdict(fit.estimated_gb, line_gb),
        }
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn recommend_settings(
    state: State<'_, Launcher>,
    data_dir: PathBuf,
    expected: adaptive::Recommendation,
) -> Reply<bool> {
    let state = state.inner().clone();
    async_runtime::spawn_blocking(move || {
        if !state.fresh_install { return Ok(false); }
        let Some(rec) = adaptive::recommend(&hardware::detect()) else { return Ok(false) };
        if rec != expected { return Ok(false); }
        let (_operation, _settings) = begin_operation(&state, "Launcher busy")?;
        if state.runner.busy() { return Ok(false); }
        reply(adaptive::seed(&state.base, &data_dir, &rec))
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
fn check_path(key: String, path: PathBuf) -> Reply<()> {
    reply(platform::check_path(&key, &path))
}

// The mutex serializes saves. A transition to frozen waits for the last
// writer, then releases the mutex so a late IPC cannot block the UI thread
// (including CloseRequested) during a download.
fn settings_write(io: &Mutex<bool>) -> Reply<MutexGuard<'_, bool>> {
    let frozen = io.lock().unwrap();
    if *frozen {
        return Err("An update is in progress".into());
    }
    Ok(frozen)
}

// Adapted from pLexiiCoGrapher's skuza-oss/vodka#1394. Always take operations
// first. While it is held, no update can freeze the launcher, so operations
// that don't touch settings can release the second guard immediately.
fn begin_operation<'a>(
    state: &'a Launcher,
    busy: &str,
) -> Reply<(MutexGuard<'a, ()>, MutexGuard<'a, bool>)> {
    let operation = state.operations.try_lock().map_err(|_| busy.to_owned())?;
    let settings = settings_write(&state.settings_io)?;
    Ok((operation, settings))
}

fn freeze_for_update<T>(state: &Launcher, update: impl FnOnce() -> Result<T>) -> Result<T> {
    let (_operation, mut frozen) =
        begin_operation(state, "Another installation or update is already in progress")
            .map_err(anyhow::Error::msg)?;
    ensure!(!state.runner.busy(), "Stop Prosecco before installing an update");
    // A PC probe may be waiting on the NVIDIA driver. Never freeze editing
    // behind it. New probes must pass the settings gate after taking this lock.
    let checks = state.pc_checks.try_lock()
        .map_err(|_| anyhow::anyhow!("Checking your PC…"))?;
    *frozen = true;
    drop(checks);
    drop(frozen);
    let result = update();
    // On success the replacement process owns settings from now on.
    if result.is_err() {
        *state.settings_io.lock().unwrap() = false;
    }
    result
}

#[test]
fn updater_rejects_a_busy_pc_probe_without_freezing_settings() {
    let state = Launcher::new(PathBuf::new());
    guarded_pc_checks(&state, || {
        let update = freeze_for_update(&state, || -> Result<()> { panic!("overlapped probe") });
        assert_eq!(update.unwrap_err().to_string(), "Checking your PC…");
        assert!(settings_write(&state.settings_io).is_ok());
    }).unwrap();
    freeze_for_update(&state, || Ok(())).unwrap();
}

#[test]
fn updater_webview_reload_can_bootstrap_after_a_failed_install() {
    let temp = tempfile::tempdir().unwrap();
    let state = Launcher::new(temp.path().to_owned());
    let replacement = state.clone();
    let mut reloaded = None;
    let failure = freeze_for_update(&state, || -> Result<()> {
        let (notify, pending) = std::sync::mpsc::channel();
        reloaded = Some(std::thread::spawn(move || {
            load_when_available(&replacement, || notify.send(()).unwrap())
        }));
        pending.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        anyhow::bail!("failed to restart")
    });
    assert_eq!(failure.unwrap_err().to_string(), "failed to restart");
    let boot = reloaded.unwrap().join().unwrap().unwrap();
    assert_eq!(boot.config_path, state.base.join("launcher-config.json"));
}

#[test]
fn updater_drains_saves_rejects_late_writes_and_reopens_only_on_failure() {
    let state = Launcher::new(PathBuf::new());
    let writer = settings_write(&state.settings_io).unwrap();
    std::thread::scope(|scope| {
        let child = scope.spawn(|| {
            freeze_for_update(&state, || -> Result<()> {
                assert!(state.operations.try_lock().is_err());
                assert!(*state.settings_io.try_lock().unwrap());
                assert!(settings_write(&state.settings_io).is_err());
                anyhow::bail!("simulated update failure")
            })
        });
        assert!(!child.is_finished());
        drop(writer);
        assert_eq!(
            child.join().unwrap().unwrap_err().to_string(),
            "simulated update failure"
        );
    });
    assert!(settings_write(&state.settings_io).is_ok());
    assert!(change_mod(&state, || Ok(())).is_ok());
    guarded_pc_checks(&state, || {
        assert!(state.operations.try_lock().is_ok());
        assert!(state.settings_io.try_lock().is_ok());
    })
    .unwrap();
    freeze_for_update(&state, || Ok(())).unwrap();
    assert!(settings_write(&state.settings_io).is_err());
}

#[test]
fn updater_success_rejects_late_operations_and_cannot_be_thawed_by_a_retry() {
    let temp = tempfile::tempdir().unwrap();
    let state = Launcher::new(temp.path().to_owned());
    let path = state.base.join("launcher-config.json");
    let original = br#"{"language":"obsolete"}"#;
    fs::write(&path, original).unwrap();

    freeze_for_update(&state, || Ok(())).unwrap();
    let frozen = "An update is in progress";
    let retry = freeze_for_update(&state, || -> Result<()> { panic!("ran a second update") });
    assert_eq!(retry.unwrap_err().to_string(), frozen);
    assert_eq!(load_bootstrap(&state).err().as_deref(), Some(frozen));
    assert_eq!(fs::read(path).unwrap().as_slice(), original);
    let change = change_mod(&state, || -> Result<()> { panic!("changed mods") });
    assert_eq!(change.unwrap_err(), frozen);
    assert_eq!(guarded_pc_checks(&state, || ()).unwrap_err(), frozen);
    let install = runtime_operation(&state, &state.base.join("vodka.exe"), false, |_| panic!("installed"));
    assert_eq!(install.err().unwrap().to_string(), frozen);
    assert!(*state.settings_io.try_lock().unwrap());
    assert!(state.operations.try_lock().is_ok());
}

#[test]
fn automatic_runtime_install_only_reserves_the_installation() {
    let temp = tempfile::tempdir().unwrap();
    let state = Launcher::new(temp.path().to_owned());
    let exe = state.base.join("vodka.exe");
    fs::write(&exe, b"fixture").unwrap();
    runtime_operation(&state, &exe, true, |root| {
        assert!(begin_operation(&state, "busy").is_ok());
        assert!(instance::lock_install(root).is_err());
        Ok(())
    }).unwrap();
    freeze_for_update(&state, || Ok(())).unwrap();
    assert!(runtime_operation(&state, &exe, true, |_| panic!("frozen")).is_err());
}

#[test]
fn updater_runtime_install_keeps_operations_exclusive_and_settings_available() {
    let temp = tempfile::tempdir().unwrap();
    let state = Launcher::new(temp.path().to_owned());
    let exe = state.base.join("vodka.exe");
    fs::write(&exe, b"fixture").unwrap();
    runtime_operation(&state, &exe, false, |_| {
        assert!(!*state.settings_io.try_lock().unwrap());
        assert!(state.operations.try_lock().is_err());
        let update = freeze_for_update(&state, || -> Result<()> { panic!("overlapped install") });
        assert_eq!(
            update.unwrap_err().to_string(),
            "Another installation or update is already in progress"
        );
        Ok(())
    })
    .unwrap();
    freeze_for_update(&state, || Ok(())).unwrap();
}

#[tauri::command]
fn save_config(
    state: State<'_, Launcher>,
    memory: State<'_, window_state::Memory>,
    config: Config,
) -> Reply<()> {
    let _lock = settings_write(&state.settings_io)?;
    reply(platform::ready(&state.base).and_then(|_| config.save(&state.base)))?;
    memory.set_enabled(config.remember_window_state);
    Ok(())
}

#[tauri::command]
fn edit_profile(
    state: State<'_, Launcher>,
    config: Config,
    action: profiles::Action,
) -> Reply<(Config, Values)> {
    let (_operation, _settings) = begin_operation(&state, "profile-busy")?;
    if state.runner.busy() {
        return Err("profile-busy".into());
    }
    reply(platform::ready(&state.base))?;
    profiles::edit(&state.base, config, action).map_err(|error| error.to_string())
}

#[tauri::command]
fn export_profile(state: State<'_, Launcher>, config: Config, path: PathBuf) -> Reply<()> {
    let _settings = settings_write(&state.settings_io)?;
    reply(profiles::export(config, &path))
}

#[tauri::command]
fn load_settings(state: State<'_, Launcher>, data_dir: PathBuf) -> Reply<Values> {
    let _lock = state.settings_io.lock().unwrap();
    reply(config::data_dir(&data_dir).and_then(|dir| settings::load(&dir)))
}

#[tauri::command]
fn load_vram_observed(data_dir: PathBuf) -> Option<settings::VramObserved> {
    if !data_dir.is_absolute() { return None; }
    settings::load_vram_observed(&data_dir)
}

#[tauri::command]
fn save_settings(state: State<'_, Launcher>, data_dir: PathBuf, changes: Values) -> Reply<Values> {
    let _lock = settings_write(&state.settings_io)?;
    reply(config::data_dir(&data_dir).and_then(|dir| settings::save(&dir, &changes)))
}

#[tauri::command]
fn load_bindings(
    state: State<'_, Launcher>,
    bindings_path: PathBuf,
    game_dir: PathBuf,
    data_dir: PathBuf,
) -> Reply<bindings::BindingsPayload> {
    let _lock = state.settings_io.lock().unwrap();
    let target = bindings::resolve_path(&bindings_path, &game_dir, &data_dir, &state.base);
    reply(bindings::load(&target))
}

#[tauri::command]
fn save_bindings(
    state: State<'_, Launcher>,
    bindings_path: PathBuf,
    game_dir: PathBuf,
    data_dir: PathBuf,
    expected: bindings::Source,
    bindings: bindings::Bindings,
) -> Reply<bindings::BindingsPayload> {
    let _lock = settings_write(&state.settings_io)?;
    reply(bindings::write_resolved(
        &bindings_path, &game_dir, &data_dir, &state.base, Some(&expected),
        |path| bindings::edit(path, &expected, Some(bindings.clone())),
    ))
}

#[tauri::command]
fn preview_bindings_import(path: PathBuf) -> Reply<bindings::ImportPreview> {
    reply(bindings::preview_import(&path))
}

#[tauri::command]
fn import_bindings(
    state: State<'_, Launcher>,
    bindings_path: PathBuf,
    game_dir: PathBuf,
    data_dir: PathBuf,
    expected: bindings::Source,
    preview: bindings::Source,
) -> Reply<bindings::BindingsPayload> {
    let _lock = settings_write(&state.settings_io)?;
    reply(bindings::write_resolved(
        &bindings_path, &game_dir, &data_dir, &state.base, Some(&expected),
        |path| bindings::import_previewed(path, &expected, &preview),
    ))
}

#[tauri::command]
fn reset_bindings(
    state: State<'_, Launcher>,
    bindings_path: PathBuf,
    game_dir: PathBuf,
    data_dir: PathBuf,
    expected: bindings::Source,
) -> Reply<bindings::BindingsPayload> {
    let _lock = settings_write(&state.settings_io)?;
    reply(bindings::write_resolved(
        &bindings_path, &game_dir, &data_dir, &state.base, Some(&expected),
        |path| bindings::edit(path, &expected, None),
    ))
}

#[tauri::command]
async fn start_process(
    app: AppHandle,
    state: State<'_, Launcher>,
    config: Config,
    kind: process::Kind,
    changes: Values,
) -> Reply<()> {
    let state = state.inner().clone();
    async_runtime::spawn_blocking(move || launch_process(app, &state, Some(config), kind, changes))
        .await.map_err(|e| e.to_string())?
}

fn launch_process(
    app: AppHandle,
    state: &Launcher,
    config: Option<Config>,
    kind: process::Kind,
    changes: Values,
) -> Reply<()> {
    let quick_play = config.is_none();
    guarded_start(state, config, |mut config| {
        if config.launch.flight.is_some() {
            return Err("Recorded benchmarks are unavailable on this Native build. Use Play.".into());
        }
        config.launch.native_d3d12 = true;
        config.launch.prepare_mode = "full".into();
        config.launch.lazy_pipelines = false;
        reply(state.runner.start(app, &state.base, config, kind, changes, quick_play))
    })
}

fn guarded_start(
    state: &Launcher,
    config: Option<Config>,
    start: impl FnOnce(Config) -> Reply<()>,
) -> Reply<()> {
    // Quick-play (--play) bypasses the webview's runtime-auto join flow, so
    // cancel any background automatic runtime batch and wait briefly for its
    // install-folder lock to release before acquiring operations/runner locks.
    cancel_and_wait_automatic_runtimes(state, Duration::from_secs(5))?;
    let (_operation, _settings) =
        begin_operation(state, "Another installation or update is already in progress")?;
    if state.runner.busy() {
        return Err("An operation is already running".into());
    }
    // Only the owner may load (and potentially migrate) saved settings. Hold
    // the same guards for that read and the entire Play preflight.
    let config = match config {
        Some(config) => config,
        None => reply(Config::load(&state.base))?,
    };
    start(config)
}

#[tauri::command]
fn stop_process(state: State<'_, Launcher>) -> Reply<()> {
    reply(state.runner.stop())
}

#[derive(Serialize)]
struct RuntimeStatus {
    packages: Vec<runtimes::Status>,
    anr: anr::State,
    #[serde(rename = "anrTrial")]
    anr_trial: anr::State,
    reblur: bool,
    mismatch: Option<pcsetup::CoreMismatch>,
}

#[tauri::command]
async fn runtime_status(larp_exe: PathBuf, native: bool) -> Reply<RuntimeStatus> {
    async_runtime::spawn_blocking(move || {
        let root = platform::validate_runtime(&larp_exe).and_then(|_| process::runtime_dir(&larp_exe)).ok();
        RuntimeStatus {
            packages: runtimes::list(root.as_deref()),
            anr: anr::renderer_status(root.as_deref(), native),
            anr_trial: root.as_deref().map_or(anr::State::Missing, anr::trial_status),
            reblur: native && root.as_deref().and_then(|base| anr::folder(base, true, false).ok())
                .is_some_and(|dir| {
                    use sha2::{Digest, Sha256};
                    let path = dir.join("Prosecco-Reblur.dll");
                    std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && adaptive::plain(&m) && m.len() < 64 * 1024 * 1024)
                        && std::fs::read(path).is_ok_and(|bytes| format!("{:x}", Sha256::digest(bytes)) == "8a9fe4eae4cec062c4c78e6753f6f9977c1c039c3268b0cb2f380bceafb3bb49")
                }),
            mismatch: pcsetup::core_mismatch(&larp_exe),
        }
    })
    .await
    .map_err(|error| error.to_string())
}

fn runtime_operation(
    state: &Launcher,
    exe: &Path,
    automatic: bool,
    action: impl FnOnce(&Path) -> Result<()>,
) -> Result<Vec<runtimes::Status>> {
    // Background transfers only need the installation lock. Reserving all
    // launcher operations over network I/O would block profiles and saves.
    let _operation = if automatic {
        None
    } else {
        let (operation, _settings) = begin_operation(state, "An installation is already in progress")
            .map_err(anyhow::Error::msg)?;
        Some(operation)
    };
    if state.runner.busy() {
        return Err(instance::InstallBusy(
            "Stop the current Prosecco operation before installing runtimes".into(),
        ).into());
    }
    let root = process::runtime_dir(exe)?;
    let _installation = instance::lock_install(&root)?;
    if automatic {
        drop(settings_write(&state.settings_io).map_err(instance::InstallBusy)?);
    }
    action(&root)?;
    Ok(runtimes::list(Some(&root)))
}

#[tauri::command]
fn begin_runtime_batch(state: State<'_, Launcher>, automatic: bool) -> Reply<u64> {
    // Reject stale UI requests before they can cancel a manual install.
    if cfg!(windows) && automatic {
        return Err("Install runtimes manually in Prosecco.".into());
    }
    let mut current = state.runtime_batch.lock().unwrap();
    if let Some(previous) = current.1.replace(runtimes::InstallBatch::new(automatic)) {
        previous.cancel();
    }
    current.0 += 1;
    Ok(current.0)
}

#[tauri::command]
fn cancel_runtime_batch(state: State<'_, Launcher>, batch: u64) {
    let mut current = state.runtime_batch.lock().unwrap();
    if current.0 == batch && let Some(active) = current.1.take() {
        active.cancel();
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum RuntimeFailure {
    Busy,
    Cancelled,
    // Preserve localized string errors for explicit repairs and download failures.
    #[serde(untagged)]
    Message(String),
}

fn runtime_failure(error: anyhow::Error, automatic: bool) -> RuntimeFailure {
    if automatic && error.is::<instance::InstallBusy>() {
        RuntimeFailure::Busy
    } else if automatic && error.is::<runtimes::InstallCancelled>() {
        RuntimeFailure::Cancelled
    } else {
        RuntimeFailure::Message(format!("{error:#}"))
    }
}

#[test]
fn runtime_contention_is_retryable_only_for_automatic_installs() {
    let dir = tempfile::tempdir().unwrap();
    let _held = instance::lock_install(dir.path()).unwrap();
    let error = || instance::lock_install(dir.path()).unwrap_err();
    let auto = runtime_failure(error(), true);
    assert_eq!(serde_json::to_value(auto).unwrap(), serde_json::json!({"kind":"busy"}));
    let manual = runtime_failure(error(), false);
    assert_eq!(serde_json::to_value(manual).unwrap(), error().to_string());
    let permanent = runtime_failure(anyhow::anyhow!("Access denied"), true);
    assert!(matches!(permanent, RuntimeFailure::Message(_)));
}

fn claim_runtime_batch(
    state: &Launcher,
    automatic: bool,
    batch: Option<u64>,
) -> Result<(runtimes::InstallBatch, Option<AutoRuntimeGuard>), RuntimeFailure> {
    if !automatic && batch.is_none() {
        return Ok((runtimes::InstallBatch::new(false), None));
    }
    let current = state.runtime_batch.lock().unwrap();
    let lease = current.1.as_ref()
        .filter(|lease| Some(current.0) == batch && lease.automatic == automatic)
        .ok_or_else(|| runtime_failure(runtimes::InstallCancelled.into(), automatic))?;
    // Register before releasing runtime_batch so quick-play cannot cancel
    // this lease and observe zero active installs between the two steps.
    let guard = automatic.then(|| AutoRuntimeGuard::enter(&state.auto_runtime));
    Ok((lease.clone(), guard))
}

#[test]
fn cancel_and_wait_automatic_runtimes_cancels_auto_batch_and_waits_for_release() {
    let state = Launcher::new(PathBuf::from("."));
    let auto_batch = runtimes::InstallBatch::new(true);
    let auto_clone = auto_batch.clone();
    state.runtime_batch.lock().unwrap().1 = Some(auto_batch);

    let (lease, guard) = claim_runtime_batch(&state, true, Some(0)).unwrap();
    assert_eq!(*state.auto_runtime.0.lock().unwrap(), 1);
    let waiter = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(25));
        drop(guard);
    });
    assert!(cancel_and_wait_automatic_runtimes(&state, Duration::from_secs(2)).is_ok());
    waiter.join().unwrap();
    assert!(auto_clone.remaining().is_err(), "automatic batch should be canceled");
    let cancelled = runtime_failure(lease.remaining().unwrap_err(), true);
    assert_eq!(serde_json::to_value(cancelled).unwrap(), serde_json::json!({"kind":"cancelled"}));
    assert!(matches!(claim_runtime_batch(&state, true, Some(0)), Err(RuntimeFailure::Cancelled)));
    assert!(matches!(claim_runtime_batch(&state, false, Some(0)), Err(RuntimeFailure::Message(_))));

    // Manual batches are not canceled by automatic quick-play cleanup.
    let manual_batch = runtimes::InstallBatch::new(false);
    let manual_clone = manual_batch.clone();
    state.runtime_batch.lock().unwrap().1 = Some(manual_batch);
    assert!(cancel_and_wait_automatic_runtimes(&state, Duration::from_millis(50)).is_ok());
    assert!(manual_clone.remaining().is_ok(), "manual batch must stay active");

    // Timeout returns a specific runtime message when an auto transfer is stuck.
    let _stuck = AutoRuntimeGuard::enter(&state.auto_runtime);
    let err = cancel_and_wait_automatic_runtimes(&state, Duration::from_millis(25)).unwrap_err();
    assert!(err.contains("Runtimes are still finishing installation"), "{err}");
}

#[tauri::command]
async fn install_runtimes(
    app: AppHandle,
    state: State<'_, Launcher>,
    larp_exe: PathBuf,
    id: Option<String>,
    native: Option<bool>,
    automatic: Option<bool>,
    batch: Option<u64>,
) -> Result<Vec<runtimes::Status>, RuntimeFailure> {
    let state = state.inner().clone();
    async_runtime::spawn_blocking(move || {
        let automatic = automatic.unwrap_or(false);
        if cfg!(windows) && automatic {
            return Err(RuntimeFailure::Cancelled);
        }
        // Keep the guard until runtime_operation has released the installation lock.
        let (lease, _auto_guard) = claim_runtime_batch(&state, automatic, batch)?;
        runtime_operation(&state, &larp_exe, automatic, |root| {
            platform::validate_runtime(&larp_exe)?;
            if id.as_deref() == Some("anr") {
                ensure!(native == Some(true) && !automatic && root == state.base
                    && larp_exe == root.join("prosecco.exe") && root.join("prosecco-portable.txt").is_file(),
                    "Install ANR from this portable launcher's Runtimes page.");
                ensure!(anr::renderer_status(Some(root), true) == anr::State::Missing,
                    "Remove the legacy Apex package before installing the isolated version.");
            }
            runtimes::install(&app, root, id.as_deref(), &lease)
        }).map_err(|error| runtime_failure(error, automatic))
    })
    .await
    .map_err(|error| RuntimeFailure::Message(error.to_string()))?
}

#[tauri::command]
async fn import_runtime(
    app: AppHandle,
    state: State<'_, Launcher>,
    larp_exe: PathBuf,
    id: String,
    files: Vec<PathBuf>,
) -> Reply<Vec<runtimes::Status>> {
    let state = state.inner().clone();
    async_runtime::spawn_blocking(move || {
        reply(runtime_operation(&state, &larp_exe, false, |root| {
            platform::validate_runtime(&larp_exe)?;
            runtimes::import(&app, root, &id, &files)
        }))
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn check_update() -> Reply<updater::UpdateInfo> {
    async_runtime::spawn_blocking(|| reply(updater::check()))
        .await
        .map_err(|error| error.to_string())?
}

/// The version from before the last update, if it is still on this PC.
#[tauri::command]
async fn kept_version(state: State<'_, Launcher>) -> Reply<Option<String>> {
    let base = state.base.clone();
    async_runtime::spawn_blocking(move || updater::kept_version(&base)).await.map_err(|error| error.to_string())
}

#[tauri::command]
async fn go_back(app: AppHandle, state: State<'_, Launcher>, larp_exe: PathBuf) -> Reply<String> {
    let state = state.inner().clone();
    async_runtime::spawn_blocking(move || {
        reply(freeze_for_update(&state, || updater::go_back(&app, &state.base, &larp_exe)))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// The version in a folder the player unpacked, if it can update this one.
#[tauri::command]
async fn update_in_folder(folder: PathBuf) -> Reply<String> {
    async_runtime::spawn_blocking(move || reply(updater::version_in(&folder)))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn install_update_folder(
    app: AppHandle,
    state: State<'_, Launcher>,
    larp_exe: PathBuf,
    folder: PathBuf,
) -> Reply<String> {
    let state = state.inner().clone();
    async_runtime::spawn_blocking(move || {
        reply(freeze_for_update(&state, || {
            updater::install_from_folder(&app, &state.base, &larp_exe, &folder)
        }))
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn install_update(
    app: AppHandle,
    state: State<'_, Launcher>,
    larp_exe: PathBuf,
    version: Option<String>,
) -> Reply<updater::UpdateInfo> {
    let state = state.inner().clone();
    async_runtime::spawn_blocking(move || {
        reply(freeze_for_update(&state, || {
            updater::install_and_restart(&app, &state.base, &larp_exe, version.as_deref())
        }))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Community links the launcher may open. Only these fixed URLs are accepted.
const COMMUNITY_LINKS: &[(&str, &str)] = &[
    ("anr", "https://github.com/apex-compute/ANR/releases/tag/FG-V.B20"),
    ("licence", "https://www.gnu.org/licenses/gpl-3.0.html"),
    ("source", concat!("https://git.gtahub.st/prosseco/Prosecco/releases/tag/v", env!("PROSECCO_LAUNCHER_VERSION"))),
    ("vodka", "https://git.gtahub.st/skuza/vodka"),
    ("vicehook", "https://vicehook.com/"),
    ("sdk-license", "https://learn.microsoft.com/legal/windows-sdk/license"),
    ("releases", "https://git.gtahub.st/prosseco/Prosecco/releases"),
    ("report-issue", diagnostics::ISSUE_URL),
    ("fluxer", "https://fluxer.gg/xBffbTvo"),
    ("nvidia-driver", "https://www.nvidia.com/en-us/geforce/drivers/"),
];

/// The folder `vodka.exe` runs from (its runtimes, the MFG ini), or the
/// launcher's own folder when vodka.exe is not chosen yet.
fn runtime_root(state: &Launcher, config: &Config) -> PathBuf {
    process::runtime_dir(&config.paths.larp_exe).unwrap_or_else(|_| state.base.clone())
}

// Automatic checks never apply a driver profile.
// This automatic startup task must not reserve Play's operation lock.
fn guarded_pc_checks<T>(state: &Launcher, check: impl FnOnce() -> T) -> Reply<T> {
    let _checks = state.pc_checks.lock().unwrap();
    drop(settings_write(&state.settings_io)?);
    Ok(check())
}

#[tauri::command]
async fn pc_checks(state: State<'_, Launcher>, config: Config, console: String, texture: String) -> Reply<Vec<pcsetup::Check>> {
    let state = state.inner().clone();
    async_runtime::spawn_blocking(move || {
        guarded_pc_checks(&state, || {
            let root = runtime_root(&state, &config);
            pcsetup::run_checks(&config, &root, &console, &texture)
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn pc_fix(state: State<'_, Launcher>, config: Config, id: String) -> Reply<String> {
    let state = state.inner().clone();
    async_runtime::spawn_blocking(move || {
        let (_operation, settings) =
            begin_operation(&state, "Another launcher operation is in progress")?;
        drop(settings);
        let root = runtime_root(&state, &config);
        reply(pcsetup::apply(&id, &config, &root))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// The exact change a reviewed PC Setup fix would make (`pagefile`, `dxr`),
/// or its restore. Read-only.
#[tauri::command]
async fn pc_setup_preview(state: State<'_, Launcher>, config: Config, id: String, restore: bool) -> Reply<serde_json::Value> {
    let state = state.inner().clone();
    async_runtime::spawn_blocking(move || {
        let (_operation, settings) =
            begin_operation(&state, "Another launcher operation is in progress")?;
        drop(settings);
        reply(platform::setup_preview(&id, restore, &config))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Applies a previewed change by its token (one UAC prompt). Only tokens the
/// preview issued are accepted, once.
#[tauri::command]
async fn pc_setup_apply(
    state: State<'_, Launcher>,
    config: Config,
    id: String,
    restore: bool,
    token: String,
) -> Reply<pcsetup::pagefile::Outcome> {
    let state = state.inner().clone();
    async_runtime::spawn_blocking(move || {
        let (_operation, settings) =
            begin_operation(&state, "Another launcher operation is in progress")?;
        drop(settings);
        if state.runner.busy() {
            return Err("Stop the game or shader preparation before changing PC settings.".into());
        }
        let root = runtime_root(&state, &config);
        let _installation = reply(instance::lock_setup(&id, &root, &config))?;
        reply(platform::setup_apply(&id, restore, &token, &config))
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
fn open_link(name: String) -> Reply<()> {
    reply((|| {
        let url = COMMUNITY_LINKS
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, url)| *url)
            .context("Unknown link")?;
        platform::open(url.as_ref())
    })())
}

#[tauri::command]
fn list_mods(config: Config) -> mods::ModList {
    mods::list(&config)
}

// Serialize changes with Play, shader preparation, save imports and updates.
fn change_mod<T>(state: &Launcher, change: impl FnOnce() -> Result<T>) -> Reply<T> {
    let (_operation, _settings) =
        begin_operation(state, "Another launcher operation is in progress")?;
    if state.runner.busy() {
        return Err("Stop the current operation before changing mods.".into());
    }
    reply(change())
}

#[tauri::command]
fn check_mods_dir(config: Config, path: PathBuf) -> Reply<PathBuf> {
    reply(mods::validate_extra_dir(&config, &path))
}

#[tauri::command]
fn toggle_mod(state: State<'_, Launcher>, config: Config, path: PathBuf, enabled: bool) -> Reply<PathBuf> {
    change_mod(&state, || mods::set_enabled(&config, &path, enabled))
}

#[tauri::command]
fn installed_mods(config: Config) -> Reply<Vec<mods::install::InstalledMod>> {
    reply(mods::install::overview(&config))
}

#[tauri::command]
async fn inspect_mod(config: Config, path: PathBuf) -> Reply<mods::install::Offer> {
    async_runtime::spawn_blocking(move || reply(mods::install::inspect(&config, &path)))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn install_mod(state: State<'_, Launcher>, config: Config, path: PathBuf, sha256: String) -> Reply<mods::install::Installed> {
    let state = state.inner().clone();
    async_runtime::spawn_blocking(move || change_mod(&state, || mods::install::install(&config, &path, &sha256)))
        .await
        .map_err(|error| error.to_string())?
}

/// The mods one press away. With the automatic option on, the ones that came
/// as a zip go in first.
#[tauri::command]
async fn ready_mods(state: State<'_, Launcher>, config: Config) -> Reply<mods::install::Shelf> {
    let state = state.inner().clone();
    async_runtime::spawn_blocking(move || {
        if config.launch.auto_mods && !state.runner.busy() {
            change_mod(&state, || mods::install::automatic(&config, &mods::install::fetch))
        } else {
            reply(mods::install::shelf(&config))
        }
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn add_ready_mod(state: State<'_, Launcher>, config: Config, id: String) -> Reply<Vec<String>> {
    let state = state.inner().clone();
    async_runtime::spawn_blocking(move || change_mod(&state, || mods::install::add(&config, &id, &mods::install::fetch)))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
fn mod_suspects(config: Config, module: Option<String>) -> Reply<Vec<mods::install::Suspect>> {
    reply(mods::install::suspects(&config, module.as_deref()))
}

#[tauri::command]
fn remove_mod(state: State<'_, Launcher>, config: Config, id: String) -> Reply<PathBuf> {
    change_mod(&state, || mods::install::remove(&config, &id))
}

#[tauri::command]
fn switch_mod(state: State<'_, Launcher>, config: Config, id: String, enabled: bool) -> Reply<()> {
    change_mod(&state, || mods::install::switch(&config, &id, enabled))
}

#[tauri::command]
fn toggle_vise(state: State<'_, Launcher>, config: Config, enabled: bool) -> Reply<()> {
    change_mod(&state, || mods::set_vise_enabled(&config, enabled))
}

#[tauri::command]
fn toggle_vise_item(state: State<'_, Launcher>, config: Config, kind: String, name: String, enabled: bool) -> Reply<()> {
    change_mod(&state, || mods::set_vise_item_enabled(&config, &kind, &name, enabled))
}

#[tauri::command]
fn open_mods_folder(state: State<'_, Launcher>, config: Config, kind: String) -> Reply<()> {
    let dir = {
        let _settings = settings_write(&state.settings_io)?;
        reply(mods::open_target(&config, &kind))? // May create the folder.
    };
    reply(open_directory(&dir))
}

fn open_directory(path: &Path) -> Result<()> {
    platform::open(path.as_os_str())
}

#[tauri::command]
fn open_logs(state: State<'_, Launcher>) -> Reply<()> {
    let logs = state.base.join("logs");
    if !logs.is_dir() {
        let _settings = settings_write(&state.settings_io)?;
        reply(fs::create_dir_all(&logs).context("Creating the logs folder"))?;
    }
    reply(open_directory(&logs))
}

#[tauri::command]
fn open_cache(path: PathBuf) -> Reply<()> {
    reply((|| {
        validate_path("cacheDir", &path)?;
        ensure!(path.is_dir(), "The cache folder does not exist yet. Prepare shaders first.");
        open_directory(&path)
    })())
}

#[test]
fn open_cache_rejects_missing_or_relative_paths_without_creating_them() {
    let temp = tempfile::tempdir().unwrap();
    let missing = temp.path().join("missing");
    assert!(open_cache(missing.clone()).is_err());
    assert!(!missing.exists());
    assert!(open_cache(PathBuf::from(".")).is_err());
}

/// The build's identity (`build.rs`), kept in the executable as
/// `VODKA-BUILD-ID:<id>;` for scripts/build-release.ps1 to check.
#[used]
static BUILD_ID: &str = concat!(
    "VODKA-BUILD-ID:",
    env!("VODKA_BUILD_ID"),
    ";PROSECCO-LAUNCHER:",
    env!("PROSECCO_LAUNCHER_VERSION"),
    ":",
    env!("PROSECCO_LAUNCHER_VERSION"),
    ";PROSECCO-LAUNCHER-ID:",
    env!("PROSECCO_LAUNCHER_ID"),
    ";",
);

fn startup_failure(app: &AppHandle, error: anyhow::Error) {
    let message = format!("{error:#}");
    eprintln!("{message}");
    platform::startup_error(app, message);
}

#[tauri::command]
fn finish_close(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Launcher>,
) -> Result<bool, String> {
    if state.runner.busy() || !updater::begin_close() {
        return Ok(false);
    }
    window_state::flush_window(&window.as_ref().window());
    window.destroy().map_err(|error| error.to_string())?;
    Ok(true)
}

fn setup_launcher(app: &AppHandle) -> Result<()> {
    let launcher = shortcut::launcher_path(app)?;
    #[cfg(windows)]
    let base = {
        // A moved preview must never open a legacy installation's settings.
        let dir = launcher.parent().context("Missing Prosecco launcher directory")?;
        ensure!(
            dir.join("prosecco-portable.txt").is_file()
                && dir.join("prosecco.exe").is_file()
                && !dir.join("vodka-portable.txt").exists()
                && !dir.join("vodka.exe").exists(),
            "Prosecco needs a folder of its own, with everything from the download in it. Unpack the whole folder again."
        );
        ensure!(updater::installed_build_id(&dir.join("prosecco.exe")).as_deref() == Some(env!("VODKA_BUILD_ID")),
            "Prosecco-Launcher.exe and prosecco.exe are not from the same version. Unpack the whole folder again.");
        ensure!(std::env::var_os("WEBVIEW2_USER_DATA_FOLDER").is_none(),
            "Remove the WebView2 user-data override to keep Prosecco separate.");
        for name in ["prosecco-portable.txt", "prosecco.exe", "launcher-config.json",
            "webview", "cache", "data", "bindings.ini"] {
            let path = dir.join(name);
            if !first_run::no_config(&path) {
                ensure!(adaptive::plain(&fs::symlink_metadata(&path)?),
                    "Prosecco portable files must not redirect to another installation.");
            }
        }
        let base = platform::base_dir(&launcher, || anyhow::bail!("Missing portable profile"))?;
        ensure!(base == dir, "Prosecco requires its private profile");
        base
    };
    #[cfg(target_os = "linux")]
    let base = platform::base_dir(&launcher, || Ok(app.path().app_config_dir()?))?;
    app.manage(Launcher::new(base));
    instance::enter(app)?;
    let play = std::env::args_os().nth(1).is_some_and(|arg| arg == quick_play::ARG);
    quick_play::start(app, play)?;
    // instance::enter validated the restart reservation before opening the UI.
    if std::env::args_os().nth(1).is_some_and(|a| a.to_string_lossy().starts_with("--after-update="))
        && let Some(receipt) = std::env::args_os().nth(2).and_then(|a| a.into_string().ok()) {
        let _ = updater::acknowledge(&app.state::<Launcher>().base, &receipt);
    }
    let base = app.state::<Launcher>().base.clone();
    std::thread::spawn(move || updater::tidy(&base));
    Ok(())
}

fn main() {
    // The narrow elevated helper of PC Setup, before any window or
    // single-instance forwarding.
    #[cfg(windows)]
    if std::env::args_os().nth(1).as_deref() == Some(platform::review::HELPER_ARG.as_ref()) {
        let args: Vec<_> = std::env::args_os().skip(2).collect();
        std::process::exit(platform::review::helper_main(&args));
    }
    #[cfg(all(target_os = "linux", not(test)))]
    if platform::lease::monitor_requested() {
        platform::lease::monitor().expect("Monitoring the runner lease");
        return;
    }
    #[cfg(all(target_os = "linux", not(test)))]
    if let Err(error) = platform::check_desktop() {
        eprintln!("{error}");
        std::process::exit(1);
    }
    // Keep the release identity in stripped ELF binaries under linker GC.
    #[cfg(target_os = "linux")]
    std::hint::black_box(concat!(
        "VODKA-SOURCE:", env!("VODKA_SOURCE_COMMIT"), ":", env!("CARGO_PKG_VERSION"), ";"
    ));
    std::hint::black_box(BUILD_ID);
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            if let Err(error) = setup_launcher(app.handle()) {
                startup_failure(app.handle(), error);
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event
                && (window.state::<Launcher>().runner.busy() || updater::busy())
            {
                api.prevent_close();
            }
            window_state::event(window, event);
        })
        .invoke_handler(tauri::generate_handler![
            bootstrap,
            finish_close,
            platform::check_setup,
            platform::install_compiler_ipc,
            platform::import_launcher_settings,
            hardware_info,
            fit::fit_check,
            flights::flights,
            flights::start_flight,
            look_back::look_back,
            report::drive_report,
            last_crash::crash_report,
            crash_sharing::crash_sharing,
            crash_sharing::set_crash_sharing,
            readiness::prepared,
            readiness::room,
            check_path,
            first_run::inspect_game_dir,
            save_config,
            shortcut::create_desktop_shortcut,
            shortcut::remove_desktop_shortcut,
            edit_profile,
            export_profile,
            recommend_settings,
            load_settings,
            load_vram_observed,
            save_settings,
            load_bindings,
            save_bindings,
            reset_bindings,
            preview_bindings_import,
            import_bindings,
            start_process,
            stop_process,
            diagnostics::build_diagnostics,
            runtime_status,
            anr::uninstall_anr,
            runtimes::open_runtime_folder,
            first_run::resolve_game_path,
            begin_runtime_batch,
            cancel_runtime_batch,
            install_runtimes,
            import_runtime,
            check_update,
            update_in_folder,
            kept_version, go_back,
            how_full,
            install_update_folder,
            install_update,
            open_logs,
            open_cache,
            list_mods,
            check_mods_dir,
            toggle_mod,
            installed_mods,
            inspect_mod,
            install_mod,
            ready_mods, add_ready_mod, mod_suspects,
            remove_mod,
            switch_mod,
            open_mods_folder,
            toggle_vise,
            toggle_vise_item,
            open_link,
            pc_checks,
            pc_fix,
            pc_setup_preview,
            pc_setup_apply,
            save_import::commands::look_for_saves,
            save_import::commands::search_for_saves,
            save_import::commands::stop_search,
            save_import::commands::look_in_folder,
            save_import::commands::bring_in_saves,
            save_import::commands::adopt_settings,
            save_import::commands::current_saves,
            save_import::commands::list_save_backups,
            save_import::commands::backup_saves,
            save_import::commands::restore_saves,
            save_import::commands::preview_save_import,
            save_import::commands::import_save_slots,
            save_import::commands::open_saves_folder,
        ])
        .run(tauri::generate_context!())
        .expect("Prosecco failed to start");
}

// Preserve existing installations without selecting a developer-specific drive
// on a new player's PC just because a folder happens to exist there.
#[cfg(any(windows, test))]
fn use_legacy_directory(dir: &Path, debug: bool) -> bool {
    dir.join("launcher-config.json").is_file() || (debug && dir.parent().is_some_and(Path::is_dir))
}

#[test]
fn release_only_reuses_an_existing_legacy_configuration() {
    let tmp = tempfile::tempdir().unwrap();
    let old = tmp.path().join("larp-launcher");
    assert!(use_legacy_directory(&old, true));
    assert!(!use_legacy_directory(&old, false));
    fs::create_dir(&old).unwrap();
    assert!(!use_legacy_directory(&old, false));
    fs::write(old.join("launcher-config.json"), b"{}").unwrap();
    assert!(use_legacy_directory(&old, false));
}

fn portable_directory(dir: &Path) -> bool {
    dir.join("launcher-config.json").is_file() || dir.join("prosecco-portable.txt").is_file()
}

#[test]
fn portable_mode_accepts_a_marker_or_an_existing_configuration() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    assert!(!portable_directory(dir));
    let marker = dir.join("prosecco-portable.txt");
    fs::write(&marker, b"").unwrap();
    assert!(portable_directory(dir));
    assert!(!dir.join("launcher-config.json").exists());
    fs::remove_file(&marker).unwrap();
    fs::create_dir(&marker).unwrap();
    assert!(!portable_directory(dir));
    fs::write(dir.join("launcher-config.json"), b"{}").unwrap();
    assert!(portable_directory(dir));
}

#[cfg(test)]
#[test]
fn test7_detect_and_seed_only_in_disposable_folder() {
    let hw = hardware::detect();
    if let Some(rec) = adaptive::recommend(&hw) {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        let data = base.join("data");
        assert!(adaptive::seed(base, &data, &rec).unwrap());
        let file = settings::path(&data);
        let mut edited = std::fs::read_to_string(&file).unwrap();
        edited.push_str("\n; preserve my edit\n");
        std::fs::write(&file, &edited).unwrap();
        assert!(!adaptive::seed(base, &data, &rec).unwrap());
        assert_eq!(std::fs::read_to_string(file).unwrap(), edited);
        println!("Test7 actual {:?} {:?} threads={} VRAM={:?} RAM={:?} profile={:?}",hw.gpu, hw.cpu_name, hw.logical_cores, hw.vram_bytes, hw.ram_bytes, serde_json::to_string(&rec).unwrap());
    } else {
        println!("Test7 no reliable automatic recommendation");
    }
}
