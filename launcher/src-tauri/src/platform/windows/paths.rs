use crate::config::{Config, GAME_EXE, Paths};
use std::{
    env,
    path::{Path, PathBuf},
};
/// Use the Windows display language, which may differ from the regional format.
pub fn system_language() -> Option<String> {
    #[cfg(windows)]
    {
        use windows::Win32::Globalization::{GetUserDefaultUILanguage, LCIDToLocaleName};
        let mut name = [0u16; 85];
        // SAFETY: the default sort ID is zero. The binding supplies the buffer length.
        let n =
            unsafe { LCIDToLocaleName(u32::from(GetUserDefaultUILanguage()), Some(&mut name), 0) };
        if n > 1 {
            return String::from_utf16(&name[..n as usize - 1]).ok();
        }
    }
    None
}

pub fn initial(base: &Path) -> Config {
    let launcher = env::current_exe().ok();
    let beside = launcher.as_deref().and_then(Path::parent);
    let cwd = env::current_dir().ok();
    initial_paths(base, beside, cwd.as_deref())
}

fn initial_paths(base: &Path, beside: Option<&Path>, cwd: Option<&Path>) -> Config {
    let game_dir = [beside, beside.and_then(Path::parent), cwd]
        .into_iter()
        .flatten()
        .find(|dir| dir.join(GAME_EXE).is_file())
        .map(Path::to_owned)
        .unwrap_or_default();
    let larp_exe = beside
        .map(|dir| dir.join("prosecco.exe"))
        .filter(|path| path.is_file())
        .unwrap_or_default();
    Config {
        paths: Paths {
            game_dir,
            larp_exe,
            data_dir: base.join("data"),
            cache_dir: base.join("cache"),
            ..Paths::default()
        },
        ..Config::default()
    }
}
/// `<dir>/<name>` when `dir` is absolute and already holds that folder:
/// the `data` and `cache` folders of a packaged or portable install.
#[cfg(test)]
pub(crate) fn existing_subdir(dir: &Path, name: &str) -> Option<PathBuf> {
    let sub = dir.join(name);
    (sub.is_absolute() && sub.is_dir()).then_some(sub)
}

pub(crate) fn save_candidates() -> Vec<(PathBuf, String)> {
    use std::fs;
    let mut candidates: Vec<(PathBuf, String)> = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        candidates.push((local.join("larp").join("data"), "LarpCity (AppData)".into()));
        for entry in fs::read_dir(&local).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if !(name.contains("larp") || name.contains("americas") || name.contains("gta")) {
                continue;
            }
            for sub in fs::read_dir(entry.path()).into_iter().flatten().flatten() {
                candidates.push((
                    sub.path().join("data"),
                    entry.file_name().to_string_lossy().into_owned(),
                ));
                for deeper in fs::read_dir(sub.path()).into_iter().flatten().flatten() {
                    candidates.push((
                        deeper.path().join("data"),
                        entry.file_name().to_string_lossy().into_owned(),
                    ));
                }
            }
        }
    }
    candidates
}

/// The drives of this PC itself: no network, no USB sticks, no discs.
pub(crate) fn fixed_drives() -> Vec<PathBuf> {
    super::pagefile::volumes()
        .into_iter()
        .filter(|v| v.fixed && v.ready)
        .map(|v| PathBuf::from(format!("{}:\\", v.letter)))
        .collect()
}

/// Desktop, Downloads and Documents, wherever Windows keeps them.
pub(crate) fn personal_folders() -> Vec<PathBuf> {
    use windows::Win32::{
        System::Com::CoTaskMemFree,
        UI::Shell::{
            FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath,
        },
    };
    [FOLDERID_Desktop, FOLDERID_Downloads, FOLDERID_Documents]
        .iter()
        .filter_map(|id| {
            // SAFETY: a known folder id; the string is the shell's until freed.
            unsafe {
                let text = SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY, None).ok()?;
                let path = text.to_string().ok().map(PathBuf::from);
                CoTaskMemFree(Some(text.0.cast()));
                path
            }
        })
        .collect()
}

/// The folders that the desktop's shortcuts to launchers point into.
pub(crate) fn launcher_folders() -> Vec<PathBuf> {
    let public = std::env::var_os("PUBLIC").map(|p| PathBuf::from(p).join("Desktop"));
    let mut folders: Vec<_> = personal_folders()
        .into_iter()
        .take(1)
        .chain(public)
        .flat_map(|desktop| std::fs::read_dir(desktop).into_iter().flatten().flatten())
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")))
        .take(300)
        .filter_map(|path| super::shortcut::target(&path))
        .filter(|exe| exe.with_file_name("launcher-config.json").is_file() || exe.with_file_name("data").is_dir())
        .filter_map(|exe| exe.parent().map(Path::to_owned))
        .collect();
    folders.sort();
    folders.dedup();
    folders
}

pub(crate) fn base_dir(
    launcher: &Path,
    _fallback: impl FnOnce() -> anyhow::Result<PathBuf>,
) -> anyhow::Result<PathBuf> {
    match launcher.parent().filter(|dir| dir.join("prosecco-portable.txt").is_file()) {
        Some(dir) => Ok(dir.to_owned()),
        None => anyhow::bail!("Missing prosecco-portable.txt beside Prosecco-Launcher.exe"),
    }
}

pub(crate) fn shader_dir(root: &Path) -> Option<PathBuf> {
    let own = root.join("shader-replace");
    if own.is_dir() {
        return Some(own);
    }
    // Only while developing: a release does not carry the folder of the PC that built it.
    #[cfg(debug_assertions)]
    {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shaders/replace");
        if source.is_dir() {
            return Some(source);
        }
    }
    None
}

pub(crate) use crate::config::validate_path as check_path;


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adaptive47_windows_profiles_ignore_stock_state() {
        let temp = tempfile::tempdir().unwrap();
        let stock = temp.path().join("stock");
        let portable = temp.path().join("portable");
        std::fs::create_dir_all(stock.join("data")).unwrap();
        std::fs::create_dir_all(&portable).unwrap();
        for name in [GAME_EXE, "vodka.exe", "bindings.ini"] {
            std::fs::write(stock.join(name), b"").unwrap();
        }
        let launcher = portable.join("Prosecco-Launcher.exe");
        std::fs::write(portable.join("vodka-portable.txt"), b"").unwrap();
        let fallback = || Ok(temp.path().join("appdata"));
        assert!(base_dir(&launcher, fallback).is_err());
        std::fs::write(portable.join("prosecco-portable.txt"), b"").unwrap();
        assert_eq!(base_dir(&launcher, fallback).unwrap(), portable);
        let config = initial_paths(&portable, Some(&portable), Some(&stock));
        assert_eq!(config.paths.game_dir, stock);
        assert!(config.paths.larp_exe.as_os_str().is_empty());
        assert!(config.paths.bindings.as_os_str().is_empty());
        assert_eq!(config.paths.data_dir, portable.join("data"));
        assert_eq!(config.paths.cache_dir, portable.join("cache"));
        std::fs::write(portable.join("prosecco.exe"), b"").unwrap();
        assert_eq!(
            initial_paths(&portable, Some(&portable), Some(&stock)).paths.larp_exe,
            portable.join("prosecco.exe")
        );
    }
}

#[cfg(test)]
pub(crate) use crate::config::migrate_core_exe as migrate_core;
