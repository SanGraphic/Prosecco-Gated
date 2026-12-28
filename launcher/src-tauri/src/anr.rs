//! Resolve ANR beside the executable that renders the frames. Keep both
//! installations independent and never replace another provider.
use crate::{Launcher, Reply};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{fs, path::{Path, PathBuf}};

const APEX: &str = "Apex Neural Rendering FG";
const DLL: &str = "OptiScaler/custom/Apex Neural Rendering FG/dlssg/nvngx_dlssg.dll";
const SELECTOR: &str = "FGNvngxReplacement";

#[derive(Serialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub(crate) enum State {
    Missing,
    CheckFiles,
    Native,
    Apex,
}

/// Only these two locations are allowed. A first-time Native install may
/// precede first Play, which normally creates the native subdirectory.
pub(crate) fn folder(base: &Path, native: bool, create: bool) -> Result<PathBuf> {
    if !native {
        return Ok(base.to_owned());
    }
    let dir = base.join("native");
    if create {
        match fs::create_dir(&dir) {
            Ok(()) => (),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e.into()),
        }
    }
    match fs::symlink_metadata(&dir) {
        Ok(meta) => ensure!(meta.is_dir() && crate::adaptive::plain(&meta),
            "ANR requires an ordinary Native folder."),
        Err(e) if !create && e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    Ok(dir)
}

pub(crate) fn renderer_status(base: Option<&Path>, native: bool) -> State {
    let Some(base) = base else { return State::Missing };
    match folder(base, native, false) {
        Ok(dir) => status(Some(&dir)),
        Err(_) => State::CheckFiles,
    }
}

// Apex FG-V.B20 full Windows package. No installer or DLL is executed by this check.
fn ordinary(root: &Path, name: &str, max: u64) -> Result<Vec<u8>> {
    let mut path = root.to_owned();
    for piece in name.split('/') {
        path.push(piece);
        let meta = fs::symlink_metadata(&path)?;
        ensure!(
            crate::adaptive::plain(&meta),
            "ANR cannot use redirected files."
        );
        if path == root.join(name) {
            ensure!(meta.is_file() && meta.len() <= max, "Unexpected ANR file.");
        } else {
            ensure!(meta.is_dir(), "Invalid ANR folder.");
        }
    }
    Ok(fs::read(path)?)
}

fn verified(root: &Path) -> Result<()> {
    for (name, size, pin) in [
        (
            "dxgi.dll",
            29_950_464,
            "1b285f895a6a24b914b8d8eaea0f2d5e9d5ff59230ca361437c0677e1f607418",
        ),
        (
            DLL,
            3_684_136,
            "94dc4f10b20d8034d9c1342385a545c60a92de9b6ddea86fd0012c7883a6e0a4",
        ),
    ] {
        let bytes = ordinary(root, name, size)?;
        ensure!(
            format!("{:x}", Sha256::digest(&bytes)) == pin,
            "Unexpected ANR FG B20 file: {name}"
        );
    }
    Ok(())
}

fn config(root: &Path) -> Result<String> {
    Ok(String::from_utf8(ordinary(
        root,
        "OptiScaler.ini",
        512 * 1024,
    )?)?)
}

// Treat ambiguous or custom configurations as read-only. Return the byte
// range of the value only, preserving even BOM, whitespace and line endings.
fn provider(text: &str) -> Result<(State, std::ops::Range<usize>)> {
    parse_provider(text, false)
}

fn parse_provider(text: &str, allow_auto: bool) -> Result<(State, std::ops::Range<usize>)> {
    let mut section = false;
    let mut seen = false;
    let mut selection = None;
    let mut input = false;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let end = offset + line.trim_end().len();
        offset += line.len();
        let row = line.trim_start_matches('\u{feff}').trim();
        if row.starts_with('[') {
            section = row.eq_ignore_ascii_case("[FrameGen]");
            ensure!(!section || !seen, "Duplicate FrameGen section.");
            seen |= section;
        } else if section && let Some((key, raw)) = row.split_once('=') {
            let value = raw.trim();
            if key.trim().eq_ignore_ascii_case("FGInput") {
                ensure!(
                    !input && (value.eq_ignore_ascii_case("nvngxfg") || (allow_auto && value.eq_ignore_ascii_case("auto"))),
                    "ANR needs the Apex FG input configuration."
                );
                input = true;
            } else if key.trim().eq_ignore_ascii_case(SELECTOR) {
                ensure!(selection.is_none(), "Duplicate ANR selection.");
                let state = if value.eq_ignore_ascii_case(APEX) {
                    State::Apex
                } else if value.eq_ignore_ascii_case("None") {
                    State::Native
                } else {
                    anyhow::bail!("Another frame provider is configured.")
                };
                selection = Some((state, end - value.len()..end));
            }
        }
    }
    ensure!(input, "Missing Apex FG input.");
    selection.context("Missing ANR selection.")
}

pub(crate) fn status(root: Option<&Path>) -> State {
    let Some(root) = root else {
        return State::Missing;
    };
    if !root.join(DLL).is_file() {
        return State::Missing;
    }
    verified(root)
        .and_then(|_| config(root))
        .and_then(|ini| provider(&ini))
        .map(|(state, _)| state)
        .unwrap_or(State::CheckFiles)
}

// The backup may also contain the user's explicit "None" selection.
pub(crate) fn check_backup_config(root: &Path) -> Result<()> {
    parse_provider(&config(root)?, true).map(|_| ())
}

// Only the isolated B20 trial may restart after OptiScaler normalizes
// FGInput. Never rewrite the INI or infer the provider from "auto".
fn restart_config(text: &str) -> Result<()> {
    ensure!(parse_provider(text, true)?.0 == State::Apex, "Select Apex B20 before Play.");
    Ok(())
}

/// Called after the complete isolated payload and directory checks.
pub(crate) fn check_trial_restart(root: &Path) -> Result<()> {
    verified(root)?;
    restart_config(&config(root)?)
}

/// The experimental provider never occupies the regular renderer folder.
pub(crate) fn trial_status(base: &Path) -> State {
    let dir = base.join("native-anr");
    match fs::symlink_metadata(&dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return State::Missing,
        Ok(m) if m.is_dir() && crate::adaptive::plain(&m) => (),
        _ => return State::CheckFiles,
    }
    if ["dxgi.dll", "OptiScaler.ini", "OptiScaler"].iter().all(|n|
        fs::symlink_metadata(dir.join(n)).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)) {
        return State::Missing;
    }
    if crate::runtimes::verify_trial(base).is_ok() { State::Apex } else { State::CheckFiles }
}

#[tauri::command]
pub(crate) async fn uninstall_anr(
    state: tauri::State<'_, Launcher>,
    larp_exe: PathBuf,
    confirmed: bool,
    trial: Option<bool>,
) -> Reply<String> {
    if !confirmed { return Err("Confirm ANR removal first.".into()); }
    let launcher = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut backup = None;
        let root = &launcher.base;
        if larp_exe != root.join("prosecco.exe") {
            return Err("Uninstall ANR only in this portable Prosecco folder.".into());
        }
        crate::reply(crate::runtime_operation(&launcher, &larp_exe, false, |base| {
            crate::platform::validate_runtime(&larp_exe)?;
            ensure!(base == root && larp_exe.is_file() && root.join("prosecco-portable.txt").is_file(),
                "Use the current portable Prosecco installation.");
            backup = Some(if trial == Some(true) {
                crate::runtimes::remove_trial(base)?
            } else {
                crate::runtimes::uninstall_anr(&folder(base, true, false)?)?
            });
            Ok(())
        }).and_then(|_| backup.map(|path| path.display().to_string()).context("Missing ANR backup")))
    }).await.map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn v717_anr_restart_accepts_only_explicit_apex_and_one_known_input() {
        let ini = format!("\u{feff}[FrameGen]\r\n FGInput = Auto \r\nFGNvngxReplacement={APEX}\r\n");
        assert!(provider(&ini).is_err());
        restart_config(&ini).unwrap();
        restart_config(&ini.replace("Auto", "nvngxfg")).unwrap();
        for invalid in [
            ini.replace(APEX, "None"), ini.replace(APEX, "Custom"), ini.replace("Auto", "Other"),
            ini.replace("Auto", "Auto\nFGInput=nvngxfg"), ini.replace("Auto", "Auto\n[FrameGen]"),
            format!("{ini}FGNvngxReplacement={APEX}"), format!("[FrameGen]\nFGNvngxReplacement={APEX}"),
        ] {
            assert!(restart_config(&invalid).is_err());
        }
    }
    #[test]
    fn anr_renderer_location_is_separate_and_scan_does_not_create_it() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        assert_eq!(folder(base, false, true).unwrap(), base);
        assert_eq!(renderer_status(Some(base), true), State::Missing);
        assert!(!base.join("native").exists());
        let native = folder(base, true, true).unwrap();
        assert_eq!(native, base.join("native"));
        fs::create_dir_all(native.join(DLL).parent().unwrap()).unwrap();
        fs::write(native.join(DLL), b"unexpected").unwrap();
        assert_eq!(renderer_status(Some(base), false), State::Missing);
        assert_eq!(renderer_status(Some(base), true), State::CheckFiles);
    }
    #[test]
    fn anr_roundtrip_preserves_other_options_and_format() {
        let original = "\u{feff}[FrameGen]\r\nFGInput=nvngxfg\r\n  FGNvngxReplacement = None \r\n[Other]\r\nFGNvngxReplacement=Keep\r\n";
        let mut text = original.to_owned();
        let (state, range) = provider(&text).unwrap();
        assert_eq!(state, State::Native);
        text.replace_range(range, APEX);
        let (state, range) = provider(&text).unwrap();
        assert_eq!(state, State::Apex);
        text.replace_range(range, "None");
        assert_eq!(text, original);
    }

    #[test]
    fn anr_unknown_ambiguous_or_incomplete_setup_stays_untouched() {
        for tail in [
            "Other",
            "None\nFGNvngxReplacement=None",
            "None\n[FrameGen]",
            "None\nFGInput=dlssg",
        ] {
            assert!(
                provider(&format!(
                    "[FrameGen]\nFGInput=nvngxfg\nFGNvngxReplacement={tail}"
                ))
                .is_err()
            );
        }
        assert!(provider("[FrameGen]\nFGNvngxReplacement=None").is_err());
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(status(Some(tmp.path())), State::Missing);
        let path = tmp.path().join("OptiScaler.ini");
        fs::write(&path, b"existing").unwrap();
        assert!(check_backup_config(tmp.path()).is_err());
        assert_eq!(fs::read(path).unwrap(), b"existing");
    }
}
