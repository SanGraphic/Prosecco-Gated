use super::*;

// The private native Play defaults retain the previously selected runtime changes.
pub(super) const ADAPTIVE_PLAY_DEFAULTS: &[&str] = &[
    "PROSECCO_ADAPTIVE_47",
    "LARP_CITY_PIPE26",
    "LARP_CITY_WRITE30",
    "LARP_CITY_PREFIX31",
    "LARP_CITY_TRIM_SPARE",
    "LARP_CITY_BLOB31",
    "PROSECCO_DEDUP_REMOVAL",
    "PROSECCO_MIP_REUSE",
    "PROSECCO_TEXTURE_HISTORY",
    "PROSECCO_TRANSFER_REUSE",
    "PROSECCO_CPU_SCHED",
    "PROSECCO_UPSTREAM_SLAB",
    "PROSECCO_UPSTREAM_LIGHT",
    "PROSECCO_UPSTREAM_FG",
    "PROSECCO_UPSTREAM_AMD",
];

/// Wave D2.7.3 Prosecco-Gated native Play defaults (Series S 1:1 quality +
/// 6 GB RTX 4050 frame-pacing tuning). Applied on native Play only when unset
/// in the parent environment so manual/batch overrides always win and shader
/// preparation hashes stay unchanged.
pub(super) const GATED_PLAY_DEFAULTS: &[(&str, &str)] = &[
    ("LARP_PC_JOB_LOOK", "15x2"),
    ("LARP_PC_TEXTURE_BIAS", "soft"),
];

/// The engine work V6 stands on, once tied to the test builds' ids. The rest
/// of what the tests proved is plain engine code now, with no switch.
/// `the_engine_still_reads_every_switch` fails when one goes missing there.
pub(super) const V6_ENGINE: &[(&str, &str)] = &[
    ("LARP_CACHE_PACK", "1"),
    ("LARP_CATALOG_MMAP", "1"),
    ("PROSECCO_VICE", "1"),
    ("PROSECCO_TEXTURE_HISTORY", "1"),
    ("PROSECCO_ASYNC_WRITE", "1"),
    ("LARP_CITY_WRITE30", "1"),
    ("LARP_CITY_PIPE26", "1"),
    ("LARP_CITY_BLOB31", "1"),
    ("LARP_CITY_FENCE26", "1"),
    ("LARP_CITY_ARC26", "1"),
    ("LARP_CITY_FIT", "1"),
    ("LARP_CITY_BEST_GAP", "1"),
    ("LARP_CITY_EXACT_COPY", "1"),
    ("LARP_TITLE_DENOISERS", "1"),
    ("PROSECCO_DRAWN_SHADOWS", "1"),
    ("LARP_TEXEVENTS_DEFER_BLOCKED", "1"),
    // Off, and said so: an inherited value must not turn them on, and several
    // are part of what prepared shaders are matched by.
    ("LARP_CARD_TIMES", "0"),
    ("LARP_PRESENT_QUEUE", "0"),
    ("LARP_CITY_V51", "0"),
    ("LARP_RT_SCOPED_BARRIERS", "0"),
    ("LARP_KEPT_AGAIN", "0"),
    ("LARP_WARM_SIBLINGS", "0"),
    ("LARP_CUT_PSO_PRELOAD", "0"),
    ("LARP_DSTORAGE_STORE_ZLIB", "0"),
    ("PROSECCO_AUTO_CPU", "0"),
    ("PROSECCO_ADAPTIVE_KEPT", "0"),
    ("PROSECCO_WIDE_KEPT", "0"),
];
/// Left to the engine whatever the PC's own environment says. Turning
/// `LARP_RT_COMPACT_PREBUILT` off used about 90 MB more and still crashed.
const LEFT_ALONE: &[&str] = &[
    "LARP_RT_COMPACT_PREBUILT",
    // Unset is off on every card. Even "0" counts as a custom translation, and
    // the engine then never uses its table of prepared shaders.
    "LARP_HOST_FLOAT",
    "LARP_SEND_AS_PREPARED_PARTS",
    "LARP_SEND_AS_PREPARED_MIN_WEIGHT",
    "LARP_SEND_AS_PREPARED_MAX_INFLIGHT",
    "LARP_SUBRENDER_WORKERS",
];

fn v6_engine(child: &mut Command) {
    for key in LEFT_ALONE {
        child.env_remove(key);
    }
    for (key, value) in V6_ENGINE {
        child.env(key, value);
    }
}

fn adaptive_play_defaults(
    child: &mut Command,
    kind: Kind,
    wrapped: bool,
    inherited: impl Fn(&str) -> bool,
) {
    if kind != Kind::Play || wrapped {
        return;
    }
    for &key in ADAPTIVE_PLAY_DEFAULTS {
        // Windows inherits these unmanaged keys, including explicit off values.
        if !inherited(key)
            && !child
                .get_envs()
                .any(|(name, _)| name.eq_ignore_ascii_case(key))
        {
            child.env(key, "1");
        }
    }
}

fn gated_play_defaults(
    child: &mut Command,
    kind: Kind,
    wrapped: bool,
    aniso16: bool,
    inherited: impl Fn(&str) -> bool,
) {
    if kind != Kind::Play || wrapped {
        return;
    }
    for &(key, value) in GATED_PLAY_DEFAULTS {
        if !inherited(key)
            && !child
                .get_envs()
                .any(|(name, _)| name.eq_ignore_ascii_case(key))
        {
            child.env(key, value);
        }
    }
    if aniso16
        && !inherited("LARP_ANISO_ALL")
        && !child
            .get_envs()
            .any(|(name, _)| name.eq_ignore_ascii_case("LARP_ANISO_ALL"))
    {
        child.env("LARP_ANISO_ALL", "1");
    }
}

/// Off until `card-*.cmd` finds that they write what ours write: on 24 December 2026 two of four did not.
/// `REWRITTEN` in trials.ts goes with it.

pub(super) const RAW_MOUSE_THREAD: &str = "LARP_MOUSE_RAW_THREAD";

/// The ray tracing mode every launch passes as `LARP_RT`, whatever the stored
/// `launch.rt` says (the config loader normalizes it to this too). PC Setup
/// reads it to describe the mode the game actually runs with.
pub(crate) const LAUNCH_RT: &str = "hardware";

// A manual uninstall can leave the backup and INI beside the restored
// loader. Only read contents when the two nonempty files are the same size.
pub(super) fn different_loaders(game_dir: &Path) -> std::io::Result<bool> {
    let original = game_dir.join("amd_fidelityfx_loader_xbox_original.dll");
    let active = game_dir.join("amd_fidelityfx_loader_xbox.dll");
    let (a, b) = (original.metadata()?, active.metadata()?);
    if !a.is_file() || !b.is_file() || a.len() == 0 || b.len() == 0 {
        return Ok(false);
    }
    if a.len() != b.len() {
        return Ok(true);
    }
    let (mut original, mut active) = (File::open(original)?, File::open(active)?);
    let (mut left, mut right) = ([0; 8192], [0; 8192]);
    let mut remaining = a.len();
    while remaining > 0 {
        let n = remaining.min(left.len() as u64) as usize;
        original.read_exact(&mut left[..n])?;
        active.read_exact(&mut right[..n])?;
        if left[..n] != right[..n] {
            return Ok(true);
        }
        remaining -= n as u64;
    }
    Ok(false)
}

/// TrueKeys needs WM_INPUT on the game window (#250). Its INI can survive an
/// uninstall, and the original loader may have been renamed before the replacement
/// was installed. Require all three files before changing the Play child.
pub(super) fn apply_truekeys_compat(
    child: &mut Command,
    kind: Kind,
    game_dir: &Path,
    user_value: Option<&std::ffi::OsStr>,
) -> bool {
    if kind != Kind::Play || user_value.is_some() || game_dir.as_os_str().is_empty() {
        return false;
    }
    if !game_dir.join("truekeys.ini").is_file() || !different_loaders(game_dir).unwrap_or(false) {
        return false;
    }
    child.env(RAW_MOUSE_THREAD, "0");
    true
}

/// The `LARP_*` variables `prepare_command` sets (or leaves unset on purpose) from the
/// launcher's settings. The settings page's own launch keys (`SETTINGS` entries with an `env`,
/// such as `LARP_RESOLUTION`) are managed too, through [`is_managed_larp_env`].
#[cfg(windows)]
pub(super) const MANAGED_LARP_ENV_KEYS: &[&str] = &[
    "LARP_LOG",
    "LARP_GAME_DIR",
    "LARP_CACHE_DIR",
    "LARP_SHADER_REPLACE",
    "LARP_DATA_DIR",
    "LARP_DLSS_PATH",
    "LARP_FSR_PATH",
    "LARP_XESS_PATH",
    "LARP_STREAMLINE_DIR",
    "LARP_MNK_BINDINGS",
    "LARP_OVERLAY_THEME",
    "LARP_XESS_FG",
    "LARP_MFG_UNLOCKER",
    "LARP_DLSS_PRESET",
    "LARP_DLSS_INT8",
    "LARP_DLSS_INT8_DIR",
    "LARP_DLSS_INT8_FG",
    "LARP_OWNED",
    "LARP_RT",
    "LARP_SUBRENDER_WORKERS",
    "LARP_LAZY_PIPELINES",
    "LARP_PERF_OVERLAY",
    "LARP_HIDE_PIPELINE_BANNER",
    "LARP_GAME_LANGUAGE",
    "LARP_ULTRAWIDE",
    "LARP_MODS_DIR",
    "LARP_NO_TEARING",
    "LARP_VSYNC",
    "LARP_ASYNC_COMPUTE",
    "LARP_WEATHER_FIX",
    "LARP_RAIN_FIX",
    "LARP_DS_TRIGGERS",
    "LARP_DS_HAPTICS",
    "LARP_DS_TRIGGER_STRENGTH",
    "LARP_DS_LIGHTBAR",
    "LARP_MIP_BIAS",
    "LARP_KEPT_MIPS_MB",
    "LARP_DSTORAGE_CACHE_GB",
    // V6 decides these on every start.
    "LARP_TEXTURE_BIAS",
    "LARP_PRESENT_QUEUE",
    "LARP_HOST_FLOAT",
    "LARP_CITY_V51",
    "LARP_RT_SCOPED_BARRIERS",
    "LARP_RR_RAW",
    "LARP_CARD_TIMES",
    "LARP_RR_RAW_PROBE",
    "LARP_RR_RAW_GUIDES",
    "LARP_TITLE_DENOISERS",
    "LARP_KEPT_AGAIN",
    "LARP_TEXEVENTS_DEFER_BLOCKED",
    "LARP_ANISO_16",
    "LARP_WARM_SIBLINGS",
    "LARP_CUT_PSO_PRELOAD",
    "LARP_DSTORAGE_STORE_ZLIB",
    "LARP_SEND_AS_PREPARED_PARTS",
    "LARP_SEND_AS_PREPARED_MIN_WEIGHT",
    "LARP_SEND_AS_PREPARED_MAX_INFLIGHT",
];

/// A `LARP_*` variable (its name in upper case) the launcher owns: cleared before each launch
/// so a value from an earlier run or the launcher's own environment cannot leak into this one.
/// Any other `LARP_*` variable is a user's diagnostic or tuning override and passes through.
#[cfg(windows)]
pub(crate) fn is_managed_larp_env(upper_name: &str) -> bool {
    MANAGED_LARP_ENV_KEYS.contains(&upper_name)
        || SETTINGS
            .iter()
            .filter_map(|def| def.env)
            .any(|key| key.eq_ignore_ascii_case(upper_name))
}

pub(super) const NATIVE_MODS_OVERRIDE: &str = "LARP_NO_MODS";

#[cfg(all(windows, test))]
pub(super) fn prepare_command(config: &Config, root: &Path, kind: Kind) -> Result<Command> {
    prepare_command_for_adapter(config, root, kind, std::env::var_os("LARP_WARP").as_deref())
}
#[cfg(all(windows, test))]
pub(super) fn prepare_command_for_adapter(
    config: &Config,
    root: &Path,
    kind: Kind,
    warp: Option<&std::ffi::OsStr>,
) -> Result<Command> {
    prepare_command_for_gpu(config, root, kind, warp, || Some("ampere".into()))
}

#[cfg(all(windows, test))]
pub(super) fn prepare_command_for_gpu(
    config: &Config,
    root: &Path,
    kind: Kind,
    warp: Option<&std::ffi::OsStr>,
    nvidia_arch: fn() -> Option<String>,
) -> Result<Command> {
    build_for_adapter(
        &LaunchContext,
        config,
        root,
        kind,
        true,
        LaunchAdapter {
            warp,
            display: None,
            nvidia_arch,
        },
    )
}

#[cfg(target_os = "linux")]
pub(crate) fn dry_check(mut config: Config) -> Result<String> {
    config.validate()?;
    let ctx = LaunchContext::new(&mut config, Kind::Play)?;
    configure_for_vendor(&mut config, Kind::Play, crate::hardware::detect().vendor_id)?;
    let root = config.paths.larp_exe.parent().unwrap();
    let child = build(
        &ctx,
        &config,
        root,
        Kind::Play,
        ctx.inherited("LARP_WARP"),
        false,
        None,
    )?;
    ctx.preflight(&child, true)
}

pub(super) fn build(
    ctx: &LaunchContext,
    config: &Config,
    root: &Path,
    kind: Kind,
    warp: Option<&std::ffi::OsStr>,
    write: bool,
    display: Option<(u32, u32)>,
) -> Result<Command> {
    build_for_adapter(
        ctx,
        config,
        root,
        kind,
        write,
        LaunchAdapter {
            warp,
            display,
            nvidia_arch: || {
                let hw = crate::hardware::detect();
                (hw.vendor_id == Some(0x10de)).then_some(hw.arch)
            },
        },
    )
}

struct LaunchAdapter<'a> {
    warp: Option<&'a std::ffi::OsStr>,
    display: Option<(u32, u32)>,
    nvidia_arch: fn() -> Option<String>,
}

fn build_for_adapter(
    ctx: &LaunchContext,
    config: &Config,
    root: &Path,
    kind: Kind,
    write: bool,
    adapter: LaunchAdapter<'_>,
) -> Result<Command> {
    let LaunchAdapter {
        warp,
        display,
        nvidia_arch,
    } = adapter;
    let paths = &config.paths;
    config::validate_runner_target(&paths.larp_exe)?;
    if let Some(reason) = crate::cpu::incompatibility(&paths.larp_exe) {
        anyhow::bail!(reason);
    }
    let mut child = ctx.child(config, root, kind);
    child
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    child.env("LARP_LOG", "info").env("NO_COLOR", "1");
    // A parent shell cannot opt this installation into an experimental renderer
    // or claim that the Apex replacement has been selected.
    for key in ["PROSECCO_TREE_TRANSITIONS", "PROSECCO_REFLECTED_SHADOWS", "PROSECCO_NATIVE", "PROSECCO_ANR_SELECTED", "PROSECCO_NV_PROFILE", "PROSECCO_MEMORY_V7", "PROSECCO_PACING_V7", "PROSECCO_STREAMING_V7", "PROSECCO_FG_GRACE_V7", "PROSECCO_ADAPTIVE_GI", "PROSECCO_SHADE_V7", "PROSECCO_FORECAST", "PROSECCO_RAIN_V7"] {
        if std::env::var_os(key).is_some() {
            child.env_remove(key);
        }
    }
    if kind == Kind::Profile {
        return Ok(child);
    }

    #[cfg(windows)]
    config::validate_path("gameDir", &paths.game_dir)?;
    config::validate_path("cacheDir", &paths.cache_dir)?;

    // Both run and prepare-shaders open this subdirectory. A valid cache
    // root can still contain a file or an inaccessible folder named shaders.
    let shaders = config::writable_dir(&paths.cache_dir.join("shaders"))?;
    if write {
        fs::create_dir_all(&shaders).with_context(|| {
            format!("Creating the shader cache directory: {}", shaders.display())
        })?;
    }
    child
        .env("LARP_GAME_DIR", &paths.game_dir)
        .env("LARP_CACHE_DIR", &paths.cache_dir);
    if crate::platform::WRAPPED && kind == Kind::Shaders {
        config::validate_path("shaderReplace", &paths.shader_replace)?;
        let dir = crate::pcsetup::resolve_shader_replace_dir(config, root)
            .context("Missing shader-replace folder for legacy shader preparation")?;
        child.env("LARP_SHADER_REPLACE", dir);
    } else {
        // Native uses render.pack. A legacy folder is ignored by the renderer,
        // but inherited 0/off would select the title shaders.
        child.env_remove("LARP_SHADER_REPLACE");
    }
    let launch = &config.launch;
    if matches!(kind, Kind::Play | Kind::Shaders) {
        // The preparation helper and the renderer must agree on the exact shader variant.
        if launch.reflected_shadows { child.env("PROSECCO_REFLECTED_SHADOWS", "1"); }
        if launch.tree_transitions { child.env("PROSECCO_TREE_TRANSITIONS", "1"); }
    }
    if launch.anr_trial && matches!(kind, Kind::Play | Kind::Shaders) {
        crate::runtimes::verify_trial(root).context("ANR is not ready. Reinstall it under Runtimes or select another generator")?;
        anyhow::ensure!(!launch.xe_mfg && !launch.use_mfg_unlocker && launch.mfg_unlocker.as_os_str().is_empty()
            && launch.dlss_int8 == "off" && !matches!(launch.beer_mode.as_str(), "reblur" | "reblur_rr"),
            "ANR needs MFG, INT8 and REBLUR off. Choose another provider or turn those options off first.");
        child.env("PROSECCO_ANR_SELECTED", "1");
    }
    let lite = launch.beer_mode == "lite";
    let reblur = matches!(launch.beer_mode.as_str(), "reblur" | "reblur_rr");
    let performance = matches!(launch.beer_mode.as_str(), "performance" | "reblur");
    let adaptive = launch.beer_mode == "adaptive";
    // Fast preparation can return before the shared hardware RT defaults.
    if reblur { child.env("LARP_RT", LAUNCH_RT); }
    let beer = lite || adaptive || matches!(launch.beer_mode.as_str(), "beer" | "plus" | "reblur_rr");
    child.env("LARP_TEXTURE_BIAS", "nvidia").env("RUST_LOG", "info");
    if beer {
        child.env("LARP_UPSCALER", "dlss").env("LARP_RR", "1");
    }
    if performance {
        child.env("LARP_UPSCALER", "dlss").env("LARP_RR", "0").env("LARP_TITLE_DENOISERS", "1");
    }
    child.env("LARP_RR_RAW", if beer {"1"} else {"0"})
        .env("PROSECCO_REBLUR", if reblur {"1"} else {"0"})
        .env("PROSECCO_BEER_PERFORMANCE", if performance {"1"} else {"0"})
        .env("PROSECCO_BEER_ADAPTIVE", if adaptive {"1"} else {"0"})
        .env("PROSECCO_BEER_PLUS", if launch.beer_mode == "plus" {"1"} else {"0"})
        .env("LARP_RR_RAW_PROBE","0")
        .env("LARP_RR_RAW_GUIDES","1");
    // On, this is what Test 8 sent: any other value rebuilds the pipelines.
    child.env("LARP_ANISO_16", if launch.aniso16 {"1"} else {"0"});
    child
        .env("PROSECCO_STREAM6", if launch.stream_guard {"1"} else {"0"})
        .env("PROSECCO_T7_LITE", if lite {"1"} else {"0"})
        // Keep identical shader selection during preparation and play, even
        // if the parent process requested the experimental pack.
        .env("PROSECCO_EVEN_BETTER", "0")
        .env("PROSECCO_AUTO_DRAW", if launch.auto_draw {"1"} else {"0"});
    v6_engine(&mut child);
    if kind == Kind::Play && launch.card_times {
        child.env("LARP_CARD_TIMES", "1");
    }
    if std::env::var_os("PROSECCO_XEMFG").is_some() { child.env_remove("PROSECCO_XEMFG"); }
    if kind == Kind::Play && launch.shadow_trace {
        child.env("PROSECCO_SHADOW_TRACE", "1");
    } else if std::env::var_os("PROSECCO_SHADOW_TRACE").is_some() {
        child.env_remove("PROSECCO_SHADOW_TRACE");
    }
    for key in ["PROSECCO_BENCH_WARM","PROSECCO_BENCH_NPC","PROSECCO_BENCH_NIGHT","PROSECCO_BENCH_RAIN","PROSECCO_FLIGHT","PROSECCO_FLIGHT_COPY","PROSECCO_FLIGHT_ROUTE","PROSECCO_FLIGHT_ABOUT","PROSECCO_FLIGHT_PROGRESS","PROSECCO_FLIGHT_RESULTS"] {
        if std::env::var_os(key).is_some(){child.env_remove(key);}
    }
    if kind == Kind::Play && let Some(flight) = &launch.flight {
        flight.tell(&mut child);
    }
    if kind == Kind::Shaders {
        // Match the screen effects selected during play without requiring a writable profile.
        if paths.data_dir.is_absolute() {
            child.env("LARP_DATA_DIR", &paths.data_dir);
        }
        // shader_cache::pipeline_host bypasses the offline hardware host for WARP.
        // Keep software validation independent of gameplay's plugin settings.
        if (!crate::platform::WRAPPED && launch.prepare_mode != "balanced")
            || warp.is_some_and(|v| v == "1")
        {
            return Ok(child);
        }
    } else {
        // A moved game folder can leave a stale, automatically saved path (#311).
        // Only a missing file should fall back. Keep reporting invalid or inaccessible paths.
        let saved_bindings = !paths.bindings.as_os_str().is_empty()
            && paths
                .bindings
                .try_exists()
                .context("Checking the key bindings file (Settings → Launcher → Key bindings file)")?;
        if saved_bindings {
            config::validate_path("bindings", &paths.bindings)
                .context("Key bindings file (Settings → Launcher → Key bindings file)")?;
        }
        let data = config::data_dir(&paths.data_dir)?;
        child.env("LARP_DATA_DIR", &data);
        #[cfg(windows)]
        let (binding_game, binding_data, binding_base) =
            (Path::new(""), data.as_path(), data.as_path());
        #[cfg(not(windows))]
        let (binding_game, binding_data, binding_base) =
            (paths.game_dir.as_path(), paths.data_dir.as_path(), root);
        let bindings_file = if saved_bindings {
            Some(paths.bindings.clone())
        } else if ctx.inherited("LARP_MNK_BINDINGS").is_some() {
            None
        } else if !write {
            Some(crate::bindings::resolve_path(
                Path::new(""),
                binding_game,
                binding_data,
                binding_base,
            ))
        } else {
            // A stale saved path falls back just like an unset one (#311).
            crate::bindings::write_resolved(
                Path::new(""),
                binding_game,
                binding_data,
                binding_base,
                None,
                |file| {
                    if !file.is_file()
                        && let Err(err) = crate::bindings::create_defaults(file)
                    {
                        // A simultaneous editor save may have created it first.
                        if !file.is_file() {
                            return Err(err);
                        }
                    }
                    Ok(file.to_owned())
                },
            )
            .ok()
        };
        #[cfg(windows)]
        let bindings_file = bindings_file.or_else(|| {
            Some(crate::bindings::resolve_path(
                Path::new(""),
                binding_game,
                binding_data,
                binding_base,
            ))
        });
        if let Some(bindings) = bindings_file {
            child.env("LARP_MNK_BINDINGS", bindings);
        }
    }

    // Balanced looks up Play's warm manifest before checking previously drawn shaders.
    // It hashes these environment values, including explicit defaults like LARP_RT.
    // The offline host skips presentation plugins and the title's mod loader.
    let dlss_dir = resolve_runtime_dir(root, &paths.game_dir, "dlss", "nvngx_dlss.dll")
        .unwrap_or_else(|| root.join("dlss"));
    let fsr_dir = resolve_runtime_dir(
        root,
        &paths.game_dir,
        "fsr",
        "amd_fidelityfx_loader_dx12.dll",
    )
    .unwrap_or_else(|| root.join("fsr"));
    let xess_dir = resolve_runtime_dir(root, &paths.game_dir, "xess", "libxess.dll")
        .or_else(|| resolve_runtime_dir(root, &paths.game_dir, "xess", "libxess_fg.dll"))
        .unwrap_or_else(|| root.join("xess"));
    let streamline_dir =
        resolve_runtime_dir(root, &paths.game_dir, "streamline", "sl.interposer.dll");
    child
        .env(
            "LARP_DLSS_PATH",
            ctx.inherited("LARP_DLSS_PATH")
                .unwrap_or(dlss_dir.as_os_str()),
        )
        .env(
            "LARP_FSR_PATH",
            ctx.inherited("LARP_FSR_PATH")
                .unwrap_or(fsr_dir.as_os_str()),
        )
        .env(
            "LARP_XESS_PATH",
            ctx.inherited("LARP_XESS_PATH")
                .unwrap_or(xess_dir.as_os_str()),
        );
    let streamline_dir = ctx
        .inherited("LARP_STREAMLINE_DIR")
        .or_else(|| streamline_dir.as_deref().map(Path::as_os_str));
    if let Some(dir) = streamline_dir {
        child.env("LARP_STREAMLINE_DIR", dir);
    }
    let saved_settings = if paths.data_dir.is_absolute() {
        settings::load(&paths.data_dir).unwrap_or_default()
    } else {
        Values::new()
    };
    let choice = FrameGenChoice::resolve(|key| ctx.inherited(key), &saved_settings);
    if kind == Kind::Play
        && let Some(rate) = choice.xess
    {
        child.env("LARP_XESS_FG", rate.to_string());
    }
    let native = kind == Kind::Play;
    if native && launch.anr_trial {
        anyhow::ensure!(streamline_dir.is_some() && choice.generator == "dlss" && choice.multiplier == "2x"
            && choice.xess.is_none() && !choice.neural_rendering && !saved_settings.get("frame_warp").is_some_and(|v| v == "on"),
            "ANR needs Streamline 2× with Frame Warp, Neural Rendering and other generators off. Choose ANR again in Graphics.");
        child.env_remove("LARP_XESS_FG").env_remove("LARP_MFG_UNLOCKER").env_remove("LARP_DLSS_INT8_FG");
    }
    if native && !matches!(crate::anr::renderer_status(Some(root), true), crate::anr::State::Missing) {
        anyhow::bail!("Legacy Apex ANR found. Open Runtimes > Optional frame generation > Uninstall ANR before Play. If you have custom files, keep them and use a fresh Prosecco folder.");
    }
    if kind == Kind::Play {
        if native {
            for (key, enabled) in [
                ("PROSECCO_MEMORY_V7", launch.native_memory),
                ("PROSECCO_PACING_V7", launch.native_pacing),
                ("PROSECCO_STREAMING_V7", launch.native_streaming),
                ("PROSECCO_FG_GRACE_V7", launch.native_fg_grace),
                ("PROSECCO_ADAPTIVE_GI", launch.native_gi_budget),
                ("PROSECCO_SHADE_V7", launch.native_shade),
                ("PROSECCO_FORECAST", launch.native_forecast && launch.weather_fix),
                ("PROSECCO_RAIN_V7", launch.native_rain && launch.rain_fix),
            ] {
                if enabled { child.env(key, "1"); }
            }
        }
        child.env("PROSECCO_NATIVE", "1");
        if native && launch.native_nv_profile {
            child.env("PROSECCO_NV_PROFILE", "1");
        }
    }
    let runtime = dlss_fg_runtime(launch, streamline_dir.is_some(), choice, nvidia_arch);
    let mfg = match resolve_mfg_unlocker(root, &paths.game_dir, launch, runtime) {
        Ok(path) => path,
        // A stale optional DLL path must not block offline preparation, or
        // Play when DLSS frame generation is only kept ready for F10.
        Err(error) if kind == Kind::Play && choice.starts_dlss() => return Err(error),
        Err(_) => None,
    };
    if let Some(ref path) = mfg {
        child.env("LARP_MFG_UNLOCKER", path);
        if write && kind == Kind::Play {
            mark_mfg_menu_seen(root);
        }
    } else if runtime == DlssFg::Int8 {
        child.env("LARP_DLSS_INT8_FG", "1");
    }
    let output = if launch.resolution == DEFAULT {
        crate::hardware::default_resolution(&launch.console, display)
    } else {
        &launch.resolution
    };
    if launch.resolution != DEFAULT
        || output != crate::hardware::default_resolution(&launch.console, None)
    {
        let resolution = SETTINGS.iter().find(|def| def.key == "resolution").unwrap();
        child.env(resolution.env.unwrap(), output);
    }
    // The INT8 proxy and Unlocker both hook NGX. Never load them together,
    // including when the user selected INT8 upscaling with Ada 3x/4x.
    if launch.dlss_int8 != "off" && mfg.is_none() {
        let dir = resolve_runtime_dir(root, &paths.game_dir, "dlss-int8", "dlssg_sm86.dll")
            .unwrap_or_else(|| root.join("dlss-int8"));
        child
            .env("LARP_DLSS_INT8", &launch.dlss_int8)
            .env("LARP_DLSS_INT8_DIR", dir);
    }
    child
        .env("LARP_RT", LAUNCH_RT)
        .env("LARP_ULTRAWIDE", if launch.ultrawide { "1" } else { "0" });
    // Optional mods never block shader preparation or Play. A missing
    // custom folder is reported in Mods and can be cleared there.
    if kind == Kind::Play || !crate::platform::WRAPPED {
        if launch.disable_native_mods {
            child.env(NATIVE_MODS_OVERRIDE, "1");
        } else {
            // The native launcher admits only a folder selected in Settings.
            let mods = if crate::platform::WRAPPED {
                crate::mods::extra_dir(config).ok().flatten()
            } else if !paths.mods_dir.as_os_str().is_empty() {
                crate::mods::validate_extra_dir(config, &paths.mods_dir).ok()
            } else {
                None
            };
            if let Some(dir) = mods {
                child.env("LARP_MODS_DIR", dir);
            }
        }
    }
    if kind==Kind::Play && let Some(flight)=&launch.flight && let Some(dir)=flight.npc_directory(root)? {
        anyhow::ensure!(!launch.disable_native_mods && paths.mods_dir.as_os_str().is_empty(),"NPC benchmark needs mods enabled and no custom mods folder");
        child.env("LARP_MODS_DIR",dir);
    }
    if let Some(bias) = launch.mip_bias {
        child.env("LARP_MIP_BIAS", bias.to_string());
    }
    // GPU crash diagnostics: the engine's device-removed data (DRED) switch,
    // set only when on. Not managed: a `LARP_D3D12_DRED` a user set by hand
    // is a diagnostic override and still reaches the game with this off.
    if launch.gpu_crash_diagnostics {
        child.env("LARP_D3D12_DRED", "1");
    }
    // Auto inherits both overrides, including a disabled HID reader. Native
    // wins over SDL in the runtime, so reset that preference when requesting
    // SDL. Auto mode still allows HID fallback if SDL cannot open the pad.
    // `LARP_SDL` (`0` keeps SDL3.dll unloaded, for triage of a pad crash) is
    // set by hand and never set or cleared here, as with `LARP_SDL_PATH`:
    // managing it would clear it before every launch.
    match launch.ds_input {
        PlayStationInput::Auto => {}
        PlayStationInput::Native => {
            child
                .env("LARP_DUALSENSE", "native")
                .env("LARP_DS_SDL", "0");
        }
        PlayStationInput::Sdl => {
            child.env("LARP_DUALSENSE", "auto").env("LARP_DS_SDL", "1");
        }
    }
    if !crate::platform::WRAPPED && kind == Kind::Shaders {
        return Ok(child);
    }

    if launch.dlss_preset != DEFAULT {
        child.env("LARP_DLSS_PRESET", &launch.dlss_preset);
    }
    let owned = [
        (launch.ultimate_edition, "9PN4LLBR8RCH"),
        (launch.vice_city_pack, "9PLVSSH8849X"),
    ]
    .into_iter()
    .filter_map(|(owned, id)| owned.then_some(id))
    .collect::<Vec<_>>();
    if !owned.is_empty() {
        child.env("LARP_OWNED", owned.join(","));
    }

    child
        .env(
            "LARP_LAZY_PIPELINES",
            if launch.lazy_pipelines { "1" } else { "0" },
        )
        .env(
            "LARP_PERF_OVERLAY",
            if launch.perf_overlay { "1" } else { "0" },
        );
    if launch.hide_pipeline_banner {
        child.env("LARP_HIDE_PIPELINE_BANNER", "1");
    }
    if !launch.game_language.is_empty() && launch.game_language != "auto" {
        child.env("LARP_GAME_LANGUAGE", &launch.game_language);
    }
    if !launch.allow_tearing {
        child.env("LARP_NO_TEARING", "1");
    }
    if launch.vsync {
        child.env("LARP_VSYNC", "1");
    }
    if !launch.async_compute {
        child.env("LARP_ASYNC_COMPUTE", "0");
    }
    // Native defaults to enabled when omitted. Send explicit Play choices
    // to both renderers. Per-game live overrides retain their own priority.
    if kind == Kind::Play {
        child.env("LARP_WEATHER_FIX", if launch.weather_fix { "1" } else { "0" });
        child.env("LARP_RAIN_FIX", if launch.rain_fix { "1" } else { "0" });
    } else {
        if launch.weather_fix {
            child.env("LARP_WEATHER_FIX", "1");
        }
        child.env_remove("LARP_RAIN_FIX");
    }
    // DualSense: left unset when on, so they turn on only while a PlayStation
    // pad is connected (`1` would force the PS5 rumble curve on Xbox pads too).
    if !launch.ds_triggers {
        child.env("LARP_DS_TRIGGERS", "0");
    }
    if !launch.ds_haptics {
        child.env("LARP_DS_HAPTICS", "0");
    }
    if matches!(
        launch.ds_trigger_strength.as_str(),
        "strong" | "medium" | "weak" | "off"
    ) {
        child.env("LARP_DS_TRIGGER_STRENGTH", &launch.ds_trigger_strength);
    }
    if launch.ds_lightbar != "dynamic" && !launch.ds_lightbar.is_empty() {
        child.env("LARP_DS_LIGHTBAR", &launch.ds_lightbar);
    }
    if let Some(mb) = launch.kept_mips_mb {
        child.env("LARP_KEPT_MIPS_MB", mb.to_string());
    }
    if let Some(cap) = launch.dstorage_cache_gb {
        child.env("LARP_DSTORAGE_CACHE_GB", cap.to_string());
    }

    if kind == Kind::Shaders {
        return Ok(child);
    }
    adaptive_play_defaults(&mut child, kind, crate::platform::WRAPPED, |key| {
        std::env::var_os(key).is_some()
    });
    gated_play_defaults(
        &mut child,
        kind,
        crate::platform::WRAPPED,
        launch.aniso16,
        |key| std::env::var_os(key).is_some(),
    );
    ctx.play(&mut child, config);
    child.args(["--console", &launch.console]);
    for (flag, value) in [
        ("--stream-budget", launch.stream_budget),
        ("--card-budget", launch.card_budget),
    ] {
        if let Some(value) = value {
            child.arg(flag).arg(value.to_string());
        }
    }
    child.arg("--");
    if launch.skip_intro {
        child.arg("-skipToIIS");
    }
    Ok(child)
}

#[cfg(all(windows, test))]
mod sdl_switch_tests {
    use super::*;

    /// `LARP_SDL=0` rules SDL out of a pad crash from the user's own
    /// environment: no input mode sets or removes it, and the launcher does
    /// not clear it as one of its own.
    #[test]
    fn larp_sdl_triage_switch_passes_through_every_input_mode() {
        const KEY: &str = "LARP_SDL";
        assert!(
            !is_managed_larp_env(KEY),
            "{KEY} must reach the game when set by hand"
        );
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("launcher");
        fs::create_dir_all(root.join("shader-replace")).unwrap();
        let game = temp.path().join("game");
        fs::create_dir_all(&game).unwrap();
        fs::write(game.join(GAME_EXE), b"exe").unwrap();
        let mut config = Config {
            paths: config::Paths {
                game_dir: game,
                larp_exe: root.join("vodka.exe"),
                data_dir: temp.path().join("data"),
                cache_dir: temp.path().join("cache"),
                ..Default::default()
            },
            ..Default::default()
        };
        for mode in [
            PlayStationInput::Auto,
            PlayStationInput::Native,
            PlayStationInput::Sdl,
        ] {
            config.launch.ds_input = mode;
            for kind in [Kind::Play, Kind::Shaders] {
                let child = prepare_command(&config, &root, kind).unwrap();
                assert!(
                    !child
                        .get_envs()
                        .any(|(key, _)| key.eq_ignore_ascii_case(KEY)),
                    "{KEY} named by the launch in {mode:?} for {kind:?}"
                );
            }
        }
    }
}

#[cfg(test)]
mod adaptive47_tests {
    use super::*;

    #[test]
    fn adaptive47_only_defaults_native_play() {
        for (kind, wrapped) in [
            (Kind::Profile, false),
            (Kind::Shaders, false),
            (Kind::Play, true),
        ] {
            let mut child = Command::new("vodka");
            adaptive_play_defaults(&mut child, kind, wrapped, |_| false);
            assert_eq!(child.get_envs().count(), 0);
        }

        let mut child = Command::new("vodka");
        adaptive_play_defaults(&mut child, Kind::Play, false, |_| false);
        assert_eq!(child.get_envs().count(), ADAPTIVE_PLAY_DEFAULTS.len());
        for key in ADAPTIVE_PLAY_DEFAULTS {
            assert!(!is_managed_larp_env(key));
        }
        assert!(
            child
                .get_envs()
                .all(|(_, value)| value == Some("1".as_ref()))
        );
    }

    #[test]
    fn the_engine_switches_win_over_whatever_is_there() {
        let mut child = Command::new("prosecco");
        for key in LEFT_ALONE.iter().chain(V6_ENGINE.iter().map(|(key, _)| key)) {
            child.env(key, "stale");
        }
        v6_engine(&mut child);
        let set: Vec<_> = child.get_envs()
            .filter_map(|(k, v)| Some((k.to_str()?, v?.to_str()?))).collect();
        assert_eq!(set.len(), V6_ENGINE.len());
        assert!(V6_ENGINE.iter().all(|fix| set.contains(fix)));
    }

    /// A switch the engine never reads is work that quietly went missing.
    #[test]
    fn the_engine_still_reads_every_switch() {
        let top = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut pending = vec![top.join("crates"), top.join("apps")];
        let mut source = String::new();
        while let Some(dir) = pending.pop() {
            for entry in fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    if !matches!(entry.file_name().to_str(), Some("target" | "tests")) {
                        pending.push(path);
                    }
                } else if path.extension().is_some_and(|e| e == "rs") && entry.file_name() != "tests.rs" {
                    source.push_str(&fs::read_to_string(&path).unwrap());
                }
            }
        }
        // These switches are consumed in the separate Native renderer crate.
        for (file, key) in [
            ("render/beer_perf.rs", "PROSECCO_BEER_PERFORMANCE"),
            ("render/raw/adaptive.rs", "PROSECCO_BEER_ADAPTIVE"),
            ("render/raw.rs", "PROSECCO_BEER_PLUS"),
            ("engine/jobs.rs", "LARP_PC_JOB_LOOK"),
            ("render/mip_bias.rs", "LARP_PC_TEXTURE_BIAS"),
            ("render/samplers.rs", "LARP_ANISO_ALL"),
        ] {
            let reader = fs::read_to_string(top.join("native/crates/tequila-pc/src").join(file)).unwrap();
            assert!(
                reader.contains(&format!("std::env::var(\"{key}\")"))
                    || reader.contains(&format!("var(\"{key}\")")),
                "Native no longer reads {key}"
            );
        }
        for key in V6_ENGINE.iter().map(|(key, _)| *key).chain(ADAPTIVE_PLAY_DEFAULTS.iter().copied())
            .chain(["PROSECCO_STREAM6", "PROSECCO_T7_LITE", "PROSECCO_EVEN_BETTER", "PROSECCO_AUTO_DRAW", "PROSECCO_BEER_PLUS", "LARP_WEATHER_FIX", "LARP_RAIN_FIX", "PROSECCO_SHADOW_TRACE", "PROSECCO_BENCH_WARM"])
        {
            assert!(source.contains(&format!("\"{key}\"")), "the engine no longer reads {key}");
        }
        // The one player-selected shadow trace is part of the 6.5 launch contract.
        // Keep the general prohibition on legacy traces, including on the same line.
        let source = source.replace("\"PROSECCO_SHADOW_TRACE\"", "");
        for tested in ["PROSECCO_T9_", "PROSECCO_T10_", "PROSECCO_T11_", "PROSECCO_DOWNTOWN", "PROSECCO_STORY", "_TRACE\""] {
            let found = source.lines().find(|l| l.contains(&format!("\"{tested}")) || (tested.starts_with('_') && l.contains("PROSECCO") && l.contains(tested)));
            assert!(found.is_none(), "a test switch is back: {found:?}");
        }
    }

    #[test]
    fn adaptive47_preserves_manual_and_child_overrides() {
        let mut child = Command::new("vodka");
        child.env("prosecco_mip_reuse", "0");
        child.env_remove("PROSECCO_CPU_SCHED");
        adaptive_play_defaults(&mut child, Kind::Play, false, |key| {
            matches!(key, "PROSECCO_ADAPTIVE_47" | "PROSECCO_UPSTREAM_FG")
        });

        assert_eq!(child.get_envs().count(), ADAPTIVE_PLAY_DEFAULTS.len() - 2);
        for (key, value) in child.get_envs() {
            match key.to_str().unwrap() {
                "PROSECCO_ADAPTIVE_47"
                | "PROSECCO_UPSTREAM_FG"
                | "PROSECCO_AUTO_CPU"
                | "PROSECCO_ADAPTIVE_VRAM"
                | "PROSECCO_VRAM_TARGET_MIB"
                | "PROSECCO_BUDGET_4800" => {
                    panic!("unexpected environment entry: {key:?}");
                }
                "prosecco_mip_reuse" => assert_eq!(value.unwrap(), "0"),
                "PROSECCO_CPU_SCHED" => assert!(value.is_none()),
                _ => assert_eq!(value.unwrap(), "1"),
            }
        }
    }

    #[test]
    fn gated_play_defaults_apply_only_to_native_play_and_respect_overrides() {
        for (kind, wrapped) in [
            (Kind::Profile, false),
            (Kind::Shaders, false),
            (Kind::Play, true),
        ] {
            let mut child = Command::new("vodka");
            gated_play_defaults(&mut child, kind, wrapped, true, |_| false);
            assert_eq!(child.get_envs().count(), 0);
        }

        let mut child = Command::new("vodka");
        gated_play_defaults(&mut child, Kind::Play, false, true, |_| false);
        let envs: std::collections::BTreeMap<_, _> = child
            .get_envs()
            .map(|(k, v)| (k.to_str().unwrap().to_owned(), v.unwrap().to_str().unwrap().to_owned()))
            .collect();
        assert_eq!(envs.get("LARP_PC_JOB_LOOK").map(String::as_str), Some("15x2"));
        assert_eq!(envs.get("LARP_PC_TEXTURE_BIAS").map(String::as_str), Some("soft"));
        assert_eq!(envs.get("LARP_ANISO_ALL").map(String::as_str), Some("1"));

        let mut no_aniso = Command::new("vodka");
        gated_play_defaults(&mut no_aniso, Kind::Play, false, false, |k| k == "LARP_PC_JOB_LOOK");
        let envs: std::collections::BTreeMap<_, _> = no_aniso
            .get_envs()
            .map(|(k, v)| (k.to_str().unwrap().to_owned(), v.unwrap().to_str().unwrap().to_owned()))
            .collect();
        assert!(!envs.contains_key("LARP_PC_JOB_LOOK"));
        assert_eq!(envs.get("LARP_PC_TEXTURE_BIAS").map(String::as_str), Some("soft"));
        assert!(!envs.contains_key("LARP_ANISO_ALL"));
    }
}
