use super::*;
use crate::tests_contract::isolated;
use serde_json::{json, to_value};
use std::collections::BTreeMap;

fn fixture(root: &Path) -> Config {
    let game = root.join("game $ 雪");
    fs::create_dir_all(&game).unwrap();
    fs::create_dir_all(root.join("shader-replace")).unwrap();
    fs::write(game.join(GAME_EXE), "").unwrap();
    fs::write(root.join("vodka.exe"), "").unwrap();
    Config {
        paths: config::Paths {
            larp_exe: root.join("vodka.exe"),
            game_dir: game,
            cache_dir: root.join("warm cache"),
            data_dir: root.join("profile"),
            ..Default::default()
        },
        ..Default::default()
    }
}

// Expand only the expected paths. Keep the actual argv and env byte-for-byte,
// including Windows separators, spaces and the spelling of the supplied root.
fn expand(root: &Path, value: &str) -> String {
    match value.strip_prefix("@/") {
        Some(path) => root
            .join(path.replace('/', std::path::MAIN_SEPARATOR_STR))
            .into_os_string()
            .into_string()
            .unwrap(),
        None => value.to_owned(),
    }
}

type Env = BTreeMap<&'static str, &'static str>;

/// What V6 sends on every start and every preparation, written out in full.
/// Do not build this from the lists in `environment.rs`: a switch that goes
/// missing there has to fail here, as the weather fixes nearly did.
fn engine() -> Env {
    Env::from([
        ("LARP_ANISO_16", "1"),
        ("LARP_CACHE_PACK", "1"),
        ("LARP_CARD_TIMES", "0"),
        ("LARP_CATALOG_MMAP", "1"),
        ("LARP_CITY_ARC26", "1"),
        ("LARP_CITY_BEST_GAP", "1"),
        ("LARP_CITY_BLOB31", "1"),
        ("LARP_CITY_EXACT_COPY", "1"),
        ("LARP_CITY_FENCE26", "1"),
        ("LARP_CITY_FIT", "1"),
        ("LARP_CITY_PIPE26", "1"),
        ("LARP_CITY_V51", "0"),
        ("LARP_CITY_WRITE30", "1"),
        ("LARP_CUT_PSO_PRELOAD", "0"),
        ("LARP_DSTORAGE_STORE_ZLIB", "0"),
        ("LARP_KEPT_AGAIN", "0"),
        ("LARP_PRESENT_QUEUE", "0"),
        ("LARP_RR_RAW", "0"),
        ("LARP_RR_RAW_GUIDES", "1"),
        ("LARP_RR_RAW_PROBE", "0"),
        ("LARP_RT_SCOPED_BARRIERS", "0"),
        ("LARP_TEXEVENTS_DEFER_BLOCKED", "1"),
        ("LARP_TEXTURE_BIAS", "nvidia"),
        ("LARP_TITLE_DENOISERS", "1"),
        ("LARP_WARM_SIBLINGS", "0"),
        ("PROSECCO_ADAPTIVE_KEPT", "0"),
        ("PROSECCO_ASYNC_WRITE", "1"),
        ("PROSECCO_AUTO_CPU", "0"),
        ("PROSECCO_AUTO_DRAW", "0"),
        ("PROSECCO_BEER_ADAPTIVE", "0"),
        ("PROSECCO_BEER_PERFORMANCE", "0"),
        ("PROSECCO_BEER_PLUS", "0"),
        ("PROSECCO_REBLUR", "0"),
        ("PROSECCO_DRAWN_SHADOWS", "1"),
        ("PROSECCO_EVEN_BETTER", "0"),
        ("PROSECCO_STREAM6", "1"),
        ("PROSECCO_T7_LITE", "0"),
        ("PROSECCO_TEXTURE_HISTORY", "1"),
        ("PROSECCO_VICE", "1"),
        ("PROSECCO_WIDE_KEPT", "0"),
        ("RUST_LOG", "info"),
    ])
}

fn basic() -> Env {
    let mut env = engine();
    env.extend([
        ("LARP_LOG", "info"),
        ("NO_COLOR", "1"),
        ("LARP_CACHE_DIR", "@/warm cache"),
        ("LARP_DATA_DIR", "@/profile"),
        ("LARP_GAME_DIR", "@/game $ 雪"),
    ]);
    if crate::platform::WRAPPED {
        env.insert("LARP_SHADER_REPLACE", "@/shader-replace");
    }
    env
}

fn shared() -> Env {
    let mut env = basic();
    env.extend([
        ("LARP_DLSS_PATH", "@/dlss"),
        ("LARP_FSR_PATH", "@/fsr"),
        ("LARP_RT", "hardware"),
        ("LARP_ULTRAWIDE", "0"),
        ("LARP_XESS_PATH", "@/xess"),
    ]);
    env
}

fn add_play_defaults(env: &mut Env) {
    env.insert("PROSECCO_NATIVE", "1");
    for flag in ["PROSECCO_MEMORY_V7", "PROSECCO_PACING_V7", "PROSECCO_STREAMING_V7",
                 "PROSECCO_FG_GRACE_V7", "PROSECCO_ADAPTIVE_GI", "PROSECCO_SHADE_V7",
                 "PROSECCO_FORECAST", "PROSECCO_RAIN_V7"] {
        env.insert(flag, "1");
    }
    env.extend(
        environment::ADAPTIVE_PLAY_DEFAULTS
            .iter()
            .copied()
            .filter_map(|key| std::env::var_os(key).is_none().then_some((key, "1"))),
    );
    env.extend(
        environment::GATED_PLAY_DEFAULTS
            .iter()
            .copied()
            .filter_map(|(key, val)| std::env::var_os(key).is_none().then_some((key, val))),
    );
    if std::env::var_os("LARP_ANISO_ALL").is_none() {
        env.insert("LARP_ANISO_ALL", "1");
    }
}

fn play() -> Env {
    let mut env = shared();
    env.remove("LARP_SHADER_REPLACE");
    add_play_defaults(&mut env);
    env.extend([
        ("LARP_DS_TRIGGER_STRENGTH", "strong"),
        ("LARP_LAZY_PIPELINES", "0"),
        ("LARP_MNK_BINDINGS", "@/profile/bindings.ini"),
        ("LARP_PERF_OVERLAY", "0"),
        ("LARP_RAIN_FIX", "1"),
        ("LARP_WEATHER_FIX", "1"),
    ]);
    env
}

fn assert_command(child: &Command, root: &Path, args: &[&str], env: Env) {
    assert_eq!(child.get_program(), root.join("vodka.exe").as_os_str());
    assert_eq!(child.get_current_dir(), Some(root));
    assert_eq!(
        child
            .get_args()
            .map(|v| v.to_str().unwrap())
            .collect::<Vec<_>>(),
        args.iter().map(|s| expand(root, s)).collect::<Vec<_>>()
    );
    let actual: BTreeMap<_, _> = child
        .get_envs()
        .filter_map(|(key, value)| {
            Some((key.to_str().unwrap(), value?.to_str().unwrap().to_owned()))
        })
        .collect();
    let expected = env
        .into_iter()
        .map(|(key, value)| (key, expand(root, value)))
        .collect();
    assert_eq!(actual, expected, "{args:?}");
}

fn action(config: &Config, root: &Path, kind: Kind, translate: bool) -> Command {
    config.validate().unwrap();
    let mut child = prepare_command_for_adapter(config, root, kind, None).unwrap();
    append_action_args(&mut child, config, kind, translate);
    child
}

#[test]
fn v712_beer_lite_is_exclusive_and_keeps_rr() {
    isolated(
        |cmd, _| { cmd.env("PROSECCO_T7_LITE", "1").env("LARP_RR_RAW", "1"); },
        |root| {
            let mut config = fixture(root);
            config.launch.native_d3d12 = true;
            for mode in ["standard", "lite", "beer", "plus"] {
                config.launch.beer_mode = mode.to_owned();
                for kind in [Kind::Play, Kind::Shaders] {
                    let child = prepare_command_for_adapter(&config, root, kind, None).unwrap();
                    let value = |key: &str| child.get_envs().find(|(k, _)| *k == key)
                        .and_then(|(_, v)| v).and_then(|v| v.to_str());
                    assert_eq!(value("PROSECCO_T7_LITE"), Some(if mode == "lite" { "1" } else { "0" }));
                    assert_eq!(value("LARP_RR_RAW"), Some(if mode == "standard" { "0" } else { "1" }));
                    assert_eq!(value("PROSECCO_BEER_PLUS"), Some(if mode == "plus" { "1" } else { "0" }));
                    if mode != "standard" {
                        assert_eq!(value("LARP_RR"), Some("1"));
                        assert_eq!(value("LARP_UPSCALER"), Some("dlss"));
                    }
                }
            }
        },
    );
}

#[test]
fn v7_both_renderers_get_explicit_play_weather_settings() {
    isolated(
        |cmd, _| {
            cmd.env("LARP_WEATHER_FIX", "1").env("LARP_RAIN_FIX", "0");
        },
        |root| {
            let mut config = fixture(root);
            for native in [false, true] {
                config.launch.native_d3d12 = native;
                for weather in [false, true] {
                    for rain in [false, true] {
                        config.launch.weather_fix = weather;
                        config.launch.rain_fix = rain;
                        let child = prepare_command_for_adapter(&config, root, Kind::Play, None).unwrap();
                        for (key, on) in [("LARP_RAIN_FIX", rain), ("LARP_WEATHER_FIX", weather)] {
                            let got = child.get_envs().find(|(k, _)| *k == key)
                                .and_then(|(_, v)| v).and_then(|v| v.to_str());
                            assert_eq!(got, Some(if on { "1" } else { "0" }), "{key} native={native}");
                        }
                    }
                }
            }
        },
    );
}

#[test]
fn v7_renderer_and_apex_selection_are_play_only() {
    isolated(
        |cmd, _| {
            cmd.env("PROSECCO_NV_PROFILE", "1").env("PROSECCO_NATIVE", "1").env("PROSECCO_ANR_SELECTED", "1");
            for flag in ["PROSECCO_MEMORY_V7", "PROSECCO_PACING_V7", "PROSECCO_STREAMING_V7", "PROSECCO_FG_GRACE_V7", "PROSECCO_ADAPTIVE_GI", "PROSECCO_SHADE_V7", "PROSECCO_FORECAST", "PROSECCO_RAIN_V7"] { cmd.env(flag, "1"); }
        },
        |root| {
            let mut config = fixture(root);
            for (native, flight, kind, expected) in [
                (false, false, Kind::Play, Some("1")),
                (true, false, Kind::Play, Some("1")),
                (true, true, Kind::Play, Some("1")),
                (true, false, Kind::Shaders, None),
                (true, false, Kind::Profile, None),
            ] {
                config.launch.native_d3d12 = native;
                config.launch.native_nv_profile = true;
                config.launch.native_memory = true;
                config.launch.native_pacing = true;
                config.launch.native_streaming = true;
                config.launch.native_fg_grace = true;
                config.launch.native_gi_budget = true;
                config.launch.native_shade = true;
                config.launch.native_forecast = true;
                config.launch.native_rain = true;
                config.launch.weather_fix = true;
                config.launch.rain_fix = true;
                config.launch.flight = flight.then(crate::flights::Flight::default);
                let child = prepare_command_for_adapter(&config, root, kind, None).unwrap();
                let value = |key: &str| child.get_envs().find(|(k, _)| *k == key)
                    .expect("must override or remove inherited selection").1.and_then(|v| v.to_str());
                assert_eq!(value("PROSECCO_NATIVE"), expected);
                for flag in ["PROSECCO_MEMORY_V7", "PROSECCO_PACING_V7", "PROSECCO_STREAMING_V7", "PROSECCO_FG_GRACE_V7", "PROSECCO_ADAPTIVE_GI", "PROSECCO_SHADE_V7", "PROSECCO_FORECAST", "PROSECCO_RAIN_V7"] { assert_eq!(value(flag), expected.filter(|v| *v == "1")); }
                assert_eq!(value("PROSECCO_NV_PROFILE"), expected.filter(|v| *v == "1"));
                assert_eq!(value("PROSECCO_ANR_SELECTED"), None);
            }
            // Turning the trials off must also suppress stale inherited requests.
            config.launch.native_memory = false;
            config.launch.native_pacing = false;
            config.launch.native_streaming = false;
            config.launch.native_fg_grace = false;
            config.launch.native_gi_budget = false;
            config.launch.native_shade = false;
            config.launch.weather_fix = false;
            config.launch.rain_fix = false;
            config.launch.flight = None;
            let disabled = prepare_command(&config, root, Kind::Play).unwrap();
            for flag in ["PROSECCO_MEMORY_V7", "PROSECCO_PACING_V7", "PROSECCO_STREAMING_V7",
                         "PROSECCO_FG_GRACE_V7", "PROSECCO_ADAPTIVE_GI", "PROSECCO_SHADE_V7",
                         "PROSECCO_FORECAST", "PROSECCO_RAIN_V7"] {
                assert!(!disabled.get_envs().any(|(k,v)| k == flag && v.is_some()), "{flag}");
            }
            let plugin = root.join("OptiScaler/custom/Apex Neural Rendering FG/dlssg");
            fs::create_dir_all(&plugin).unwrap();
            fs::write(plugin.join("nvngx_dlssg.dll"), b"").unwrap();
            fs::write(root.join("OptiScaler.ini"), "[FrameGen]\nFGInput=nvngxfg\nFGNvngxReplacement=Apex Neural Rendering FG\n").unwrap();
            config.launch.native_d3d12 = false;
            let child = prepare_command_for_adapter(&config, root, Kind::Play, None).unwrap();
            assert!(!child.get_envs().any(|(k,v)| k == "PROSECCO_ANR_SELECTED" && v == Some("1".as_ref())));
            config.launch.native_d3d12 = true;
            let selected = |cfg: &Config| prepare_command_for_adapter(cfg, root, Kind::Play, None).unwrap()
                .get_envs().any(|(k,v)| k == "PROSECCO_ANR_SELECTED" && v == Some("1".as_ref()));
            assert!(!selected(&config));
            fs::create_dir(root.join("native")).unwrap();
            for name in ["OptiScaler", "OptiScaler.ini"] {
                fs::rename(root.join(name), root.join("native").join(name)).unwrap();
            }
            for legacy in [true, false] {
                config.launch.native_d3d12 = legacy;
                let result = prepare_command_for_adapter(&config, root, Kind::Play, None);
                assert!(result.unwrap_err().to_string().contains("Uninstall ANR"));
                prepare_command_for_adapter(&config, root, Kind::Shaders, None).unwrap();
            }
        },
    );
}

#[test]
fn shadow_trace_is_opt_in_for_play_only() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for (on, kind, expected) in [(false, Kind::Play, false), (true, Kind::Play, true), (true, Kind::Shaders, false)] {
        let mut config = fixture(root);
        config.launch.shadow_trace = on;
        assert!(!config.launch.portable().shadow_trace);
        let child = prepare_command_for_adapter(&config, root, kind, None).unwrap();
        assert_eq!(child.get_envs().any(|(k,v)| k == "PROSECCO_SHADOW_TRACE" && v == Some(std::ffi::OsStr::new("1"))), expected);
    }
}

#[test]
fn the_frame_rate_switches_reach_the_engine_on_their_own() {
    const KEYS: [&str; 5] = [
        "LARP_RR_RAW", "PROSECCO_T7_LITE", "PROSECCO_AUTO_DRAW", "LARP_CARD_TIMES", "PROSECCO_EVEN_BETTER",
    ];
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let sent = |mode: &str, auto, times, kind| {
        let mut config = fixture(root);
        config.launch.beer_mode = mode.into();
        (config.launch.auto_draw, config.launch.card_times) = (auto, times);
        let child = prepare_command_for_adapter(&config, root, kind, None).unwrap();
        KEYS.map(|key| {
            let (_, value) = child.get_envs().find(|(k, _)| *k == key).unwrap();
            value.unwrap().to_str().unwrap().to_owned()
        }).concat()
    };
    assert_eq!(sent("standard", false, false, Kind::Play), "00000");
    // The rewritten shaders stay off with either BEER, see REWRITTEN_SHADERS.
    assert_eq!(sent("beer", false, false, Kind::Play), "10000");
    assert_eq!(sent("plus", false, false, Kind::Play), "10000");
    assert_eq!(sent("plus", false, false, Kind::Shaders), "10000");
    assert_eq!(sent("beer", false, false, Kind::Shaders), "10000");
    assert_eq!(sent("lite", false, false, Kind::Play), "11000");
    assert_eq!(sent("lite", true, false, Kind::Play), "11100");
    assert_eq!(sent("lite", false, true, Kind::Play), "11010");
    // Preparing is never timed, and prepares the shaders the game will play with.
    assert_eq!(sent("lite", false, true, Kind::Shaders), "11000");
}

#[test]
fn default_play_command() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let config = fixture(root);
    assert_eq!(runtime_dir(&config.paths.larp_exe).unwrap(), root);
    let child = action(&config, root, Kind::Play, false);
    assert_command(
        &child,
        root,
        &[
            "run",
            "@/game $ 雪/game_scarlett_master.exe",
            "--execute",
            "--console",
            "series-s",
            "--",
            "-skipToIIS",
        ],
        play(),
    );
    assert!(config.paths.data_dir.join("bindings.ini").is_file());
    assert!(!config.paths.game_dir.join("bindings.ini").exists());
    assert!(config.paths.cache_dir.join("shaders").is_dir());
}

#[test]
fn configured_play_and_balanced_have_distinct_environment_contracts() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut config = fixture(root);
    config.launch = config::LaunchOptions {
        console: "series-x".into(),
        resolution: "2560x1440".into(),
        skip_intro: false,
        stream_budget: Some(3072),
        card_budget: Some(6144),
        kept_mips_mb: Some(512),
        ultimate_edition: true,
        vice_city_pack: true,
        dlss_preset: "K".into(),
        dlss_int8: "m-int8".into(),
        mip_bias: Some(-0.5),
        subrender_workers: 5,
        lazy_pipelines: true,
        prepare_mode: "balanced".into(),
        perf_overlay: true,
        hide_pipeline_banner: true,
        game_language: "pt-BR".into(),
        ultrawide: true,
        disable_native_mods: true,
        allow_tearing: false,
        vsync: true,
        async_compute: false,
        weather_fix: true,
        rain_fix: true,
        gpu_crash_diagnostics: true,
        ds_input: PlayStationInput::Sdl,
        ds_triggers: false,
        ds_trigger_strength: "weak".into(),
        ds_lightbar: "amber".into(),
        ds_haptics: false,
        dstorage_cache_gb: Some(0),
        ..Default::default()
    };
    config
        .theme
        .colors
        .insert("accent".into(), "#abcdef".into());
    config.paths.bindings = root.join("custom.ini");
    fs::write(&config.paths.bindings, "").unwrap();
    for (dir, marker) in [
        ("dlss", "nvngx_dlss.dll"),
        ("fsr", "amd_fidelityfx_loader_dx12.dll"),
        ("xess", "libxess_fg.dll"),
        ("dlss-int8", "dlssg_sm86.dll"),
        ("streamline", "sl.interposer.dll"),
        ("mfg", "MFGUnlocker.dll"),
    ] {
        let folder = config.paths.game_dir.join("bin").join(dir);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(marker), "").unwrap();
    }
    // Beside the runner wins over the same marker under game/bin.
    fs::create_dir(root.join("dlss")).unwrap();
    fs::write(root.join("dlss/nvngx_dlss.dll"), "").unwrap();
    settings::save(
        &config.paths.data_dir,
        &Values::from([
            ("frame_generator".into(), "dlss".into()),
            ("frame_generation".into(), "2x".into()),
        ]),
    )
    .unwrap();

    let mut expected = shared();
    expected.extend([
        ("LARP_D3D12_DRED", "1"),
        ("LARP_DLSS_INT8", "m-int8"),
        ("LARP_DLSS_INT8_DIR", "@/game $ 雪/bin/dlss-int8"),
        ("LARP_DS_SDL", "1"),
        ("LARP_DUALSENSE", "auto"),
        ("LARP_FSR_PATH", "@/game $ 雪/bin/fsr"),
        ("LARP_DLSS_INT8_FG", "1"),
        ("LARP_MIP_BIAS", "-0.5"),
        ("LARP_NO_MODS", "1"),
        ("LARP_RESOLUTION", "2560x1440"),
        ("LARP_STREAMLINE_DIR", "@/game $ 雪/bin/streamline"),
        ("LARP_ULTRAWIDE", "1"),
        ("LARP_XESS_PATH", "@/game $ 雪/bin/xess"),
    ]);
    assert_command(
        &action(&config, root, Kind::Shaders, false),
        root,
        &[
            "prepare-shaders",
            "@/game $ 雪",
            "--console",
            "series-x",
            "--prepare-mode",
            "balanced",
        ],
        expected.clone(),
    );
    assert!(!root.join(MFG_UI_INI).exists());

    add_play_defaults(&mut expected);
    expected.remove("LARP_SHADER_REPLACE");
    expected.extend([
        ("LARP_ASYNC_COMPUTE", "0"),
        ("LARP_DLSS_PRESET", "K"),
        ("LARP_DSTORAGE_CACHE_GB", "0"),
        ("LARP_DS_HAPTICS", "0"),
        ("LARP_DS_LIGHTBAR", "amber"),
        ("LARP_DS_TRIGGERS", "0"),
        ("LARP_DS_TRIGGER_STRENGTH", "weak"),
        ("LARP_GAME_LANGUAGE", "pt-BR"),
        ("LARP_HIDE_PIPELINE_BANNER", "1"),
        ("LARP_KEPT_MIPS_MB", "512"),
        ("LARP_LAZY_PIPELINES", "1"),
        ("LARP_MNK_BINDINGS", "@/custom.ini"),
        ("LARP_NO_TEARING", "1"),
        ("LARP_OWNED", "9PN4LLBR8RCH,9PLVSSH8849X"),
        ("LARP_PERF_OVERLAY", "1"),
        ("LARP_RAIN_FIX", "1"),
        ("LARP_VSYNC", "1"),
        ("LARP_WEATHER_FIX", "1"),
    ]);
    assert_command(
        &action(&config, root, Kind::Play, false),
        root,
        &[
            "run",
            "@/game $ 雪/game_scarlett_master.exe",
            "--execute",
            "--console",
            "series-x",
            "--stream-budget",
            "3072",
            "--card-budget",
            "6144",
            "--",
        ],
        expected,
    );
    assert!(!root.join(MFG_UI_INI).exists());
}

#[test]
fn prepare_and_legacy_translate_argv_and_environment() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut config = fixture(root);
    for (mode, translate, args, env) in [
        (
            "full",
            false,
            &[
                "prepare-shaders",
                "@/game $ 雪",
                "--console",
                "series-s",
                "--pipelines",
            ][..],
            basic(),
        ),
        (
            "fast",
            false,
            &["prepare-shaders", "@/game $ 雪", "--console", "series-s"],
            basic(),
        ),
        (
            "balanced",
            false,
            &[
                "prepare-shaders",
                "@/game $ 雪",
                "--console",
                "series-s",
                "--prepare-mode",
                "balanced",
            ],
            shared(),
        ),
        (
            "full",
            true,
            &["translate", "@/game $ 雪", "--pipelines"],
            basic(),
        ),
        ("fast", true, &["translate", "@/game $ 雪"], basic()),
    ] {
        config.launch.prepare_mode = mode.into();
        assert_command(
            &action(&config, root, Kind::Shaders, translate),
            root,
            args,
            env,
        );
    }
    config.launch.prepare_mode = "balanced".into();
    let mut warp =
        prepare_command_for_adapter(&config, root, Kind::Shaders, Some("1".as_ref())).unwrap();
    append_action_args(&mut warp, &config, Kind::Shaders, false);
    assert_command(
        &warp,
        root,
        &[
            "prepare-shaders",
            "@/game $ 雪",
            "--console",
            "series-s",
            "--prepare-mode",
            "balanced",
        ],
        basic(),
    );
    assert!(!config.paths.data_dir.exists());
    assert!(!config.paths.game_dir.join("bindings.ini").exists());
    assert!(config.paths.cache_dir.join("shaders").is_dir());
}

#[test]
fn preparation_can_omit_a_relative_profile_but_play_requires_absolute_data() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut config = fixture(root);
    config.paths.data_dir = "relative".into();
    assert!(prepare_command(&config, root, Kind::Play).is_err());
    for mode in ["fast", "full", "balanced"] {
        config.launch.prepare_mode = mode.into();
        let child = action(&config, root, Kind::Shaders, false);
        assert!(
            !child
                .get_envs()
                .any(|(key, value)| key == "LARP_DATA_DIR" && value.is_some())
        );
    }
    config.paths.data_dir = root.join("profile");
    config.paths.cache_dir = "relative".into();
    for kind in [Kind::Play, Kind::Shaders] {
        assert!(prepare_command(&config, root, kind).is_err());
    }
}

#[test]
#[cfg(windows)]
fn only_an_unsupported_failed_preparation_can_fall_back_and_never_balanced() {
    use std::os::windows::process::ExitStatusExt;

    let runner = Runner::default();
    let decide = |kind, mode, code, line: &str| {
        let mut diagnostics = Diagnostics::default();
        diagnostics.observe(kind, &Line { source: "stderr", text: String::from(line) }, line);
        let report = RunReport {
            exit: ExitStatus::from_raw(code),
            pid: 0,
            started: 0,
            unknown_prepare: unsupported_preparation(line),
            compatibility_mode: false,
            diagnostics,
        };
        runner.should_translate(kind, &report, mode)
    };
    let console = "error: unexpected argument '--console' found";
    for mode in ["fast", "balanced", "full"] {
        let message = decide(Kind::Shaders, mode, 2, console).unwrap_err().to_string();
        assert!(message.contains("older release") && message.contains("came with this launcher"));
        assert!(message.contains("Settings → Launcher"));
        assert!(decide(Kind::Shaders, mode, 2, &format!("prepare-shaders: {console}")).is_err());
    }
    assert!(!decide(Kind::Play, "fast", 2, console).unwrap());
    assert!(!decide(Kind::Shaders, "fast", 0, console).unwrap());
    assert!(!decide(Kind::Shaders, "fast", 2, "unexpected argument '--console-mode'").unwrap());
    let unknown = "error: unrecognized subcommand 'prepare-shaders'";
    for mode in ["fast", "full"] {
        let result = decide(Kind::Shaders, mode, 1, unknown);
        if cfg!(windows) {
            assert!(result.unwrap_err().to_string().contains("Native pipelines"));
        } else {
            assert!(result.unwrap());
        }
    }
    for kind in [Kind::Play, Kind::Profile] {
        assert!(!decide(kind, "full", 1, unknown).unwrap());
    }
    assert!(!decide(Kind::Shaders, "full", 0, unknown).unwrap());
    assert!(!decide(Kind::Shaders, "full", 1, "cannot open cache").unwrap());
    let unsupported = "error: unexpected argument '--prepare-mode'";
    assert_eq!(
        decide(Kind::Shaders, "balanced", 1, unsupported)
            .unwrap_err()
            .to_string(),
        if cfg!(windows) {
            "This game program cannot prepare Native pipelines. Choose the prosecco.exe that came with this launcher."
        } else {
            "Balanced requires a newer Prosecco core. Update or choose Fast or Full."
        }
    );
    runner.active.lock().unwrap().cancelled = true;
    for mode in ["fast", "full", "balanced"] {
        assert!(!decide(Kind::Shaders, mode, 1, unknown).unwrap());
    }
}

#[test]
fn native_play_and_launcher_readiness_need_no_legacy_shader_folders() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut config = fixture(root);
    fs::remove_dir(root.join("shader-replace")).unwrap();
    // An old configuration can still name a folder from a previous install.
    config.paths.shader_replace = root.join("missing old shader pack");
    config.validate().unwrap();
    assert!(!root.join("even-better").exists());

    let child = prepare_command(&config, root, Kind::Play).unwrap();
    let bindings: BTreeMap<_, _> = child.get_envs().collect();
    assert_eq!(bindings.get(std::ffi::OsStr::new("LARP_SHADER_REPLACE")), Some(&None));
    assert_eq!(bindings.get(std::ffi::OsStr::new("PROSECCO_EVEN_BETTER")), Some(&Some(std::ffi::OsStr::new("0"))));
    assert_eq!(bindings.get(std::ffi::OsStr::new("LARP_CACHE_DIR")), Some(&Some(config.paths.cache_dir.as_os_str())));
    assert!(!root.join("shader-replace").exists());

    let capabilities = to_value(crate::platform::capabilities(root, &config)).unwrap();
    assert_eq!(capabilities["requiredChecks"], json!(["cpu", "gamefiles"]));
    assert_eq!(capabilities["actions"], json!(["play", "profile"]));
    assert!(capabilities["shaderDir"].is_null());
}

#[test]
fn native_preparation_rejects_inherited_legacy_pack_and_wrapped_validates_it() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut config = fixture(root);
    let pack = |cfg: &Config| {
        let child = prepare_command(cfg, root, Kind::Shaders).unwrap();
        child.get_envs().find_map(|(key, value)| {
            (key == "LARP_SHADER_REPLACE").then(|| value.map(|v| v.to_owned()))
        }).unwrap()
    };
    // An explicit env_remove is required even when a folder exists. Native
    // preparation uses render.pack. Only the wrapped tool consumes loose shaders.
    let wrapped = crate::platform::WRAPPED;
    assert_eq!(pack(&config), wrapped.then(|| root.join("shader-replace").into_os_string()));
    config.paths.shader_replace = root.join("custom");
    if wrapped {
        assert!(prepare_command(&config, root, Kind::Shaders).is_err());
    } else {
        assert_eq!(pack(&config), None);
    }
    fs::create_dir(&config.paths.shader_replace).unwrap();
    assert_eq!(pack(&config), wrapped.then(|| config.paths.shader_replace.as_os_str().to_owned()));
}

#[test]
fn explicit_profile_and_play_probe_have_different_guards_and_environments() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut config = fixture(root);
    config.launch.dlss_preset = "K".into();
    config.launch.dlss_int8 = "m-int8".into();
    for vendor in [None, Some(0x1002), Some(0x8086)] {
        assert!(configure_for_vendor(&mut config.clone(), Kind::Profile, vendor).is_err());
        for kind in [Kind::Play, Kind::Shaders] {
            let mut effective = config.clone();
            assert!(!configure_for_vendor(&mut effective, kind, vendor).unwrap());
            assert!(!effective.launch.use_mfg_unlocker);
            assert_eq!(effective.launch.dlss_preset, "default");
            assert_eq!(effective.launch.dlss_int8, "off");
        }
    }
    for kind in [Kind::Play, Kind::Shaders, Kind::Profile] {
        let mut effective = config.clone();
        assert!(configure_for_vendor(&mut effective, kind, Some(0x10de)).unwrap());
        assert_eq!(effective, config);
    }
    config.paths.game_dir.clear();
    assert_command(
        &action(&config, root, Kind::Profile, false),
        root,
        &["nvprofile"],
        Env::from([("LARP_LOG", "info"), ("NO_COLOR", "1")]),
    );
    assert!(!config.paths.cache_dir.exists());
}

// Independent snapshot, including launch settings supplied by the shared title schema.
const MANAGED: &str = "
    LOG GAME_DIR CACHE_DIR SHADER_REPLACE DATA_DIR DLSS_PATH FSR_PATH XESS_PATH
    STREAMLINE_DIR MNK_BINDINGS OVERLAY_THEME XESS_FG MFG_UNLOCKER DLSS_PRESET
    DLSS_INT8 DLSS_INT8_DIR DLSS_INT8_FG OWNED RT SUBRENDER_WORKERS LAZY_PIPELINES PERF_OVERLAY
    HIDE_PIPELINE_BANNER GAME_LANGUAGE ULTRAWIDE MODS_DIR NO_TEARING VSYNC ASYNC_COMPUTE
    WEATHER_FIX RAIN_FIX DS_TRIGGERS DS_HAPTICS DS_TRIGGER_STRENGTH DS_LIGHTBAR MIP_BIAS
    KEPT_MIPS_MB DSTORAGE_CACHE_GB RESOLUTION DISPLAY_MODE HDR HDR_PAPER_WHITE FRAME_RATE UPSCALER
    UPSCALER_SCALE SHARPENING SHARPENER RR FRAME_GENERATION FRAME_GENERATOR REFLEX
    FRAME_WARP_MAX_DEG TEXTURE_DETAIL DEPTH_OF_FIELD FIRST_PERSON VIGNETTE AIM_VIGNETTE DARK_EDGES
    HEAT_HAZE WHITER_SUNLIGHT DRAW_SCALE CROWD_DENSITY TRAFFIC_DENSITY PANEL_SCALE FRAME_PACING
    TEXTURE_BIAS PRESENT_QUEUE HOST_FLOAT CITY_V51 RT_SCOPED_BARRIERS RR_RAW CARD_TIMES RR_RAW_PROBE RR_RAW_GUIDES TITLE_DENOISERS
    KEPT_AGAIN TEXEVENTS_DEFER_BLOCKED ANISO_16 WARM_SIBLINGS CUT_PSO_PRELOAD DSTORAGE_STORE_ZLIB
    SEND_AS_PREPARED_PARTS SEND_AS_PREPARED_MIN_WEIGHT SEND_AS_PREPARED_MAX_INFLIGHT";

/// Any translator switch, whatever its value, makes the engine treat every shader as
/// custom: its table of prepared shaders goes unused, and each update prepares them all again.
#[test]
fn no_start_sets_a_translator_switch() {
    fn names(source: &str, list: &str) -> Vec<String> {
        let start = source.find(&format!("pub const {list}: &[&str] = &[")).expect("the list");
        let body = &source[start..];
        let names: Vec<_> = body[..body.find("];").unwrap()]
            .split('"')
            .filter(|part| part.starts_with("LARP_"))
            .map(str::to_owned)
            .collect();
        assert!(!names.is_empty(), "{list}");
        names
    }
    let key = include_str!("../../../../crates/larp-shader/src/emit/key.rs");
    let lib = include_str!("../../../../crates/larp-shader/src/lib.rs");
    let switches: Vec<_> = [(lib, "SWITCHES"), (key, "LATER_SWITCHES"), (key, "EMULATION")]
        .into_iter()
        .flat_map(|(source, list)| names(source, list))
        .collect();
    assert!(switches.iter().any(|name| name == "LARP_HOST_FLOAT"));
    for set in [play(), basic(), shared()] {
        for name in set.keys() {
            assert!(!switches.iter().any(|switch| switch == name), "{name}");
        }
    }
}

/// Left to the engine, and never inherited.
const RETIRED: &str = "LARP_RT_COMPACT_PREBUILT";

#[test]
fn every_action_removes_stale_managed_values_and_inherits_user_overrides() {
    isolated(
        |child, root| {
            // Seed the actual declarations so additions also differ from the golden map.
            for key in MANAGED_LARP_ENV_KEYS
                .iter()
                .copied()
                .chain(SETTINGS.iter().filter_map(|def| def.env))
            {
                child.env(key, "stale");
            }
            child.env("larp_hdr", "mixed case");
            let inherited_mods = root.join("stock mods");
            fs::create_dir(&inherited_mods).unwrap();
            child.env("larp_mods_dir", inherited_mods);
            child.env("larp_mnk_bindings", "stock bindings.ini");
            child.env("prosecco_adaptive_47", "0");
            child.env("PROSECCO_AUTO_CPU", "0");
            for key in [
                "PIPELINE_WORKERS",
                "RT_FAST_TRACE",
                "NO_MODS",
                "WARP",
                "D3D12_DRED",
                "DUALSENSE",
                "DS_SDL",
                "MOUSE_RAW_THREAD",
                "FUTURE_OVERRIDE",
            ] {
                child.env(format!("LARP_{key}"), "override");
            }
        },
        |root| {
            let mut config = fixture(root);
            fs::write(config.paths.game_dir.join("bindings.ini"), b"stock").unwrap();
            for (kind, mode, translate, set) in [
                (Kind::Play, "full", false, play()),
                (Kind::Shaders, "full", false, basic()),
                (Kind::Shaders, "fast", false, basic()),
                (Kind::Shaders, "balanced", false, shared()),
                (Kind::Shaders, "full", true, basic()),
                (Kind::Shaders, "fast", true, basic()),
                (
                    Kind::Profile,
                    "full",
                    false,
                    Env::from([("LARP_LOG", "info"), ("NO_COLOR", "1")]),
                ),
            ] {
                config.launch.prepare_mode = mode.into();
                let mut expected: BTreeMap<_, _> = MANAGED
                    .split_whitespace()
                    .map(|key| (format!("LARP_{key}"), None))
                    .collect();
                if kind != Kind::Profile {
                    expected.extend(RETIRED.split_whitespace().map(|key| (key.to_owned(), None)));
                }
                expected.extend(
                    set.into_iter()
                        .map(|(key, value)| (key.to_owned(), Some(expand(root, value)))),
                );
                let mut child = prepare_command(&config, root, kind).unwrap();
                append_action_args(&mut child, &config, kind, translate);
                // Missing entries inherit, explicit None removes. Comparing both
                // catches accidental clearing of diagnostics even on Profile.
                let actual: BTreeMap<_, _> = child
                    .get_envs()
                    .map(|(key, value)| {
                        (
                            key.to_str().unwrap().to_ascii_uppercase(),
                            value.map(|v| v.to_str().unwrap().to_owned()),
                        )
                    })
                    .collect();
                assert_eq!(actual, expected, "{kind:?} {mode} translate={translate}");
                assert!(!actual.contains_key("PROSECCO_ADAPTIVE_47"));
                assert_eq!(actual.get("PROSECCO_AUTO_CPU").is_some(), kind != Kind::Profile);
            }
            assert_eq!(
                fs::read(config.paths.game_dir.join("bindings.ini")).unwrap(),
                b"stock"
            );
            assert!(config.paths.data_dir.join("bindings.ini").is_file());
        },
    );
}

#[test]
fn process_status_and_batched_log_payloads() {
    let mut status = Status {
        kind: Kind::Shaders,
        active: true,
        message: "Preparing".into(),
        done: Some(1),
        total: Some(4),
        failed: false,
        cancelled: false,
        startup_error: None,
        crash: None,
        without_beer: None,
    };
    assert_eq!(
        to_value(&status).unwrap(),
        json!({
            "kind": "shaders", "active": true, "message": "Preparing", "done": 1, "total": 4,
            "failed": false, "cancelled": false, "startupError": null, "crash": null, "withoutBeer": null
        })
    );
    status.kind = Kind::Play;
    status.active = false;
    status.message = "Failed".into();
    status.done = None;
    status.total = None;
    status.failed = true;
    for (error, wire) in [
        (StartupError::Agility, json!("agility")),
        (StartupError::EnhancedBarriers, json!("enhancedBarriers")),
        (StartupError::GameBuild, json!("gameBuild")),
        (
            StartupError::D3d12(0x80004005),
            json!({"d3d12": 2147500037_u32}),
        ),
    ] {
        status.startup_error = Some(error);
        assert_eq!(
            to_value(&status).unwrap(),
            json!({
                "kind": "play", "active": false, "message": "Failed", "done": null, "total": null,
                "failed": true, "cancelled": false, "startupError": wire, "crash": null, "withoutBeer": null
            })
        );
    }
    assert_eq!(to_value(Kind::Profile).unwrap(), "profile");
    let lines = [
        Line {
            source: "launcher",
            text: "Starting".into(),
        },
        Line {
            source: "stdout",
            text: "1/2".into(),
        },
        Line {
            source: "stderr",
            text: "warning".into(),
        },
    ];
    assert_eq!(
        to_value(&lines[..]).unwrap(),
        json!([
            {"source": "launcher", "text": "Starting"},
            {"source": "stdout", "text": "1/2"},
            {"source": "stderr", "text": "warning"}
        ])
    );
}

#[test]
fn v715_modes_cannot_leak_or_force_rr_for_performance() {
    isolated(
        |cmd, _| { cmd.env("PROSECCO_REBLUR","1").env("PROSECCO_BEER_ADAPTIVE","1").env("PROSECCO_BEER_PERFORMANCE","1").env("PROSECCO_T7_LITE", "1").env("LARP_RR_RAW", "1"); },
        |root| {
            let mut config = fixture(root);
            config.launch.native_d3d12 = true;
            for mode in ["standard", "lite", "beer", "plus", "performance", "adaptive", "reblur", "reblur_rr"] {
                config.launch.beer_mode = mode.to_owned();
                for kind in [Kind::Play, Kind::Shaders] {
                    let child = prepare_command_for_adapter(&config, root, kind, None).unwrap();
                    let value = |key: &str| child.get_envs().find(|(k, _)| *k == key)
                        .and_then(|(_, v)| v).and_then(|v| v.to_str());
                    assert_eq!(value("PROSECCO_T7_LITE"), Some(if mode == "lite" { "1" } else { "0" }));
                    assert_eq!(value("LARP_RR_RAW"), Some(if matches!(mode, "standard" | "performance" | "reblur") { "0" } else { "1" }));
                    assert_eq!(value("PROSECCO_BEER_PLUS"), Some(if mode == "plus" { "1" } else { "0" }));
                    if matches!(mode, "reblur" | "reblur_rr") {
                        assert_eq!(value("LARP_RT"), Some("hardware"));
                    }
                    if mode == "standard" {
                        assert_eq!(value("LARP_RR"), None);
                        assert_eq!(value("LARP_UPSCALER"), None);
                    }
                    assert_eq!(value("PROSECCO_REBLUR"), Some(if matches!(mode, "reblur" | "reblur_rr") { "1" } else { "0" }));
                    assert_eq!(value("PROSECCO_BEER_PERFORMANCE"), Some(if matches!(mode, "performance" | "reblur") { "1" } else { "0" }));
                    assert_eq!(value("PROSECCO_BEER_ADAPTIVE"), Some(if mode == "adaptive" { "1" } else { "0" }));
                    if matches!(mode, "performance" | "reblur") {
                        assert_eq!(value("LARP_RR"), Some("0"));
                        assert_eq!(value("LARP_TITLE_DENOISERS"), Some("1"));
                        assert_eq!(value("LARP_UPSCALER"), Some("dlss"));
                    } else if mode != "standard" {
                        assert_eq!(value("LARP_RR"), Some("1"));
                        assert_eq!(value("LARP_UPSCALER"), Some("dlss"));
                    }
                }
            }
        },
    );
}
