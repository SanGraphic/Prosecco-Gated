//! Whether a start would be a good one: shaders prepared by this version for
//! these settings, and room left on the drive and in the PC's memory.

use std::{fs, path::Path};

use serde::{Deserialize, Serialize};

use crate::{Config, Reply, settings};

/// What a finished preparation was for. Another version, console or
/// reflection choice needs shaders of its own.
#[derive(Debug, Deserialize, PartialEq, Serialize)]
struct Stamp {
    build: String,
    console: String,
    reflections: String,
    sharp_textures: bool,
}

impl Stamp {
    fn of(config: &Config) -> Self {
        Self {
            build: env!("VODKA_BUILD_ID").into(),
            console: config.launch.console.clone(),
            reflections: family(&config.launch.beer_mode).into(),
            sharp_textures: config.launch.aniso16,
        }
    }
}

/// BEER Lite draws with BEER's own shaders and other figures.
fn family(mode: &str) -> &str {
    if mode == "lite" { "beer" } else { mode }
}

const STAMP: &str = "prepared.json";
/// Releases whose engine makes the very same shaders as this one: 6.0.0 to 6.2.0. What
/// they prepared still counts. Empty this when the engine's shaders change.
const SAME_SHADERS: [&str; 6] = [
    "c306d3a1fbe6-20261224082551", "9f17974acea1-20261224121309", "cf8bad30c435-20261224124827",
    "9f2decc1abd7-20261224140509", "aa1fdeeab65f-20261224184119", "1403bac38934-20261224203144",
];

pub(crate) fn note_prepared(config: &Config) -> anyhow::Result<()> {
    settings::atomic_write(&config.paths.cache_dir.join(STAMP), &serde_json::to_vec_pretty(&Stamp::of(config))?)
}

/// `yes`, `older` (prepared, but not for this version and these settings) or `no`.
#[tauri::command]
pub(crate) fn prepared(config: Config) -> &'static str {
    if config.paths.cache_dir.as_os_str().is_empty() {
        return "no";
    }
    let Ok(text) = fs::read(config.paths.cache_dir.join(STAMP)) else { return "no" };
    match serde_json::from_slice::<Stamp>(&text) {
        Ok(stamp) if stamp == (Stamp { build: stamp.build.clone(), ..Stamp::of(&config) })
            && (stamp.build == env!("VODKA_BUILD_ID") || SAME_SHADERS.contains(&&*stamp.build)) => "yes",
        _ => "older",
    }
}

/// The engine keeps read game files here, about 11 GB once it has seen the city.
const STORE_GB: f64 = 11.0;
/// It stops adding to them below about this much free space, and Windows and
/// the shaders need some too.
const SPARE_GB: f64 = 5.0;
/// Free memory under this, before the game has even started, means swapping.
const MEMORY_GB: f64 = 3.0;

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Room {
    disk_free_gb: Option<f64>,
    disk_needs_gb: f64,
    memory_free_gb: Option<f64>,
    low: Vec<&'static str>,
}

fn weigh(disk_free_gb: Option<f64>, stored_gb: f64, memory_free_gb: Option<f64>) -> Room {
    let disk_needs_gb = (STORE_GB - stored_gb).max(0.0) + SPARE_GB;
    let mut low = Vec::new();
    if disk_free_gb.is_some_and(|free| free < disk_needs_gb) {
        low.push("disk");
    }
    if memory_free_gb.is_some_and(|free| free < MEMORY_GB) {
        low.push("memory");
    }
    Room { disk_free_gb, disk_needs_gb, memory_free_gb, low }
}

fn stored_gb(cache: &Path) -> f64 {
    fs::metadata(cache.join("dstorage").join("data.bin")).map_or(0.0, |m| m.len() as f64 / f64::from(1 << 30))
}

#[tauri::command]
pub(crate) async fn room(config: Config) -> Reply<Room> {
    tauri::async_runtime::spawn_blocking(move || {
        let cache = &config.paths.cache_dir;
        weigh(crate::pcsetup::free_gb(cache), stored_gb(cache), crate::pcsetup::free_memory_gb())
    })
    .await
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepared_means_this_version_and_these_settings() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        assert_eq!(prepared(config.clone()), "no");
        config.paths.cache_dir = dir.path().into();
        assert_eq!(prepared(config.clone()), "no");
        note_prepared(&config).unwrap();
        assert_eq!(prepared(config.clone()), "yes");
        let mut other = config.clone();
        other.launch.beer_mode = "plus".into();
        assert_eq!(prepared(other), "older");
        // What does not reach the shaders does not ask for them again.
        config.launch.vsync = !config.launch.vsync;
        assert_eq!(prepared(config.clone()), "yes");
        fs::write(dir.path().join(STAMP), "{").unwrap();
        assert_eq!(prepared(config), "older");
    }

    #[test]
    fn a_hotfix_keeps_what_the_release_before_it_prepared() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.paths.cache_dir = dir.path().into();
        let by = |build: &str| {
            let stamp = Stamp { build: build.into(), ..Stamp::of(&config) };
            fs::write(dir.path().join(STAMP), serde_json::to_vec(&stamp).unwrap()).unwrap();
        };
        for earlier in SAME_SHADERS {
            by(earlier);
            assert_eq!(prepared(config.clone()), "yes");
        }
        let mut other = config.clone();
        other.launch.beer_mode = "plus".into();
        assert_eq!(prepared(other), "older");
        by("000000000000-20250101000000");
        assert_eq!(prepared(config.clone()), "older");
    }

    #[test]
    fn room_counts_what_is_already_stored() {
        assert_eq!(weigh(Some(12.0), 0.0, Some(8.0)).low, ["disk"]);
        // The same drive once the game's files are in the store.
        let full = weigh(Some(6.0), 11.4, Some(2.0));
        assert_eq!((full.disk_needs_gb, full.low), (5.0, vec!["memory"]));
        assert!(weigh(None, 0.0, None).low.is_empty());
    }
}
