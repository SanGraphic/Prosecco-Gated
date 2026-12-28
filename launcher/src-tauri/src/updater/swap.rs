use std::{
    fs::{self, File, Metadata},
    io::{self, Read, Write},
    path::Path,
    sync::Mutex,
};

use anyhow::{Context, Result, anyhow, ensure};

const LAUNCHER: &str = "Prosecco-Launcher.exe";
static UPDATE: Mutex<()> = Mutex::new(());

/// The caller validates the release before handing us its launcher bytes.
/// The restart callback must stop and reap any failed child before returning.
pub(super) fn apply(
    base: &Path,
    bytes: &[u8],
    restart: impl FnOnce(&Path, &Path) -> Result<()>,
) -> Result<()> {
    let _update = UPDATE
        .try_lock()
        .map_err(|_| anyhow!("Launcher update already active"))?;
    ensure!(!bytes.is_empty(), "Empty launcher update");
    ensure!(
        base.is_absolute(),
        "Expected an absolute launcher directory"
    );
    for dir in base.ancestors() {
        ensure!(
            plain_metadata(dir)?.is_dir(),
            "Invalid launcher directory: {}",
            dir.display()
        );
    }
    let launcher = base.join(LAUNCHER);
    let old_meta = plain_metadata(&launcher)?;
    ensure!(old_meta.is_file(), "Expected installed {LAUNCHER}");

    let mut staged = tempfile::NamedTempFile::new_in(base)?;
    staged.write_all(bytes)?;
    #[cfg(unix)]
    staged.as_file().set_permissions(old_meta.permissions())?;
    staged.as_file().sync_all()?;

    // Windows can rename a mapped executable even when its image prevents
    // deletion. Move the old file aside before publishing via no-clobber.
    let recovery = tempfile::Builder::new()
        .prefix(".prosecco-launcher-update-")
        .rand_bytes(12)
        .tempdir_in(base)?;
    let original = recovery.path().join(LAUNCHER);
    ensure!(
        plain_metadata(&launcher)?.is_file(),
        "Installed launcher changed"
    );
    move_to_vacant(&launcher, &original).context("Backing up the installed launcher")?;
    let recovery = recovery.keep();
    let result = match staged.persist_noclobber(&launcher) {
        Ok(file) => {
            drop(file);
            restart(&launcher, &original).or_else(|error| {
                rollback(&launcher, &original, bytes).map_err(|rollback_error| {
                    anyhow!(
                        "{error:#}. Launcher rollback failed: {rollback_error:#}. Backup: {}",
                        original.display()
                    )
                })?;
                Err(error)
            })
        }
        Err(error) => {
            let install_error = error.error;
            match move_to_vacant(&original, &launcher) {
                Ok(()) => Err(anyhow!(install_error).context("Installing the verified launcher")),
                Err(rollback_error) => Err(anyhow!(
                    "Installing launcher: {install_error}. Launcher rollback failed: {rollback_error:#}. Backup: {}",
                    original.display()
                )),
            }
        }
    };

    // The new process acknowledges only after obtaining ownership and opening
    // its window. Failed starts leave the original accessible for recovery.
    if result.is_err() {
        let _ = fs::remove_dir(&recovery);
    }
    result
}

pub(super) fn plain_metadata(path: &Path) -> Result<Metadata> {
    let meta =
        fs::symlink_metadata(path).with_context(|| format!("Inspecting {}", path.display()))?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            meta.file_attributes() & 0x400 == 0,
            "Linked path: {}",
            path.display()
        );
    }
    ensure!(!meta.is_symlink(), "Linked path: {}", path.display());
    Ok(meta)
}

pub(super) fn rollback(launcher: &Path, original: &Path, expected: &[u8]) -> Result<()> {
    let rejected = original.with_file_name("rejected");
    match fs::symlink_metadata(launcher) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return move_to_vacant(original, launcher);
        }
        Err(error) => return Err(error.into()),
        Ok(_) => ensure!(plain_metadata(launcher)?.is_file(), "Launcher was replaced"),
    }
    move_to_vacant(launcher, &rejected)?;
    let restore = (|| {
        ensure!(
            plain_metadata(&rejected)?.len() == expected.len() as u64,
            "Launcher was changed during restart"
        );
        let mut file = File::open(&rejected)?;
        let mut buffer = [0; 16 * 1024];
        for chunk in expected.chunks(buffer.len()) {
            file.read_exact(&mut buffer[..chunk.len()])?;
            ensure!(
                &buffer[..chunk.len()] == chunk,
                "Launcher was changed during restart"
            );
        }
        ensure!(
            file.read(&mut buffer[..1])? == 0,
            "Launcher grew during restart"
        );
        drop(file);
        move_to_vacant(original, launcher)
    })();
    if let Err(error) = restore {
        move_to_vacant(&rejected, launcher).with_context(|| {
            format!(
                "{error:#}. Could not restore intervening file: {}",
                rejected.display()
            )
        })?;
        return Err(error);
    }
    let _ = fs::remove_file(rejected);
    Ok(())
}

#[cfg(windows)]
pub(super) fn move_to_vacant(from: &Path, to: &Path) -> Result<()> {
    use windows::{Win32::Storage::FileSystem::MoveFileW, core::HSTRING};
    // SAFETY: both paths are owned, NUL-terminated strings for the call.
    unsafe {
        MoveFileW(
            &HSTRING::from(from.as_os_str()),
            &HSTRING::from(to.as_os_str()),
        )
    }?;
    Ok(())
}

#[cfg(not(windows))]
pub(super) fn move_to_vacant(from: &Path, to: &Path) -> Result<()> {
    fs::hard_link(from, to)?;
    if let Err(error) = fs::remove_file(from) {
        let _ = fs::remove_file(to);
        return Err(error.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    static TEST_UPDATE: Mutex<()> = Mutex::new(());

    #[test]
    fn launcher47_failed_restart_rolls_back_and_preserves_fixture() -> Result<()> {
        let _serial = TEST_UPDATE.lock().unwrap();
        let dir = tempfile::tempdir()?;
        let base = dir.path();
        let launcher = base.join(LAUNCHER);
        fs::write(&launcher, b"old")?;
        for name in ["prosecco.exe", "settings.ini", "save.dat", "cache.bin"] {
            fs::write(base.join(name), name)?;
        }
        let error = apply(base, b"updated", |path, _| {
            assert_eq!(path, launcher);
            assert_eq!(fs::read(path)?, b"updated");
            Err(anyhow!("Restart rejected"))
        })
        .unwrap_err();
        assert_eq!(error.to_string(), "Restart rejected");
        assert_eq!(fs::read(&launcher)?, b"old");
        assert_eq!(base.read_dir()?.count(), 5);

        apply(base, b"next", |_, old| {
            assert_eq!(fs::read(old)?, b"old");
            Ok(())
        })?;
        assert_eq!(fs::read(launcher)?, b"next");
        for name in ["prosecco.exe", "settings.ini", "save.dat", "cache.bin"] {
            assert_eq!(fs::read(base.join(name))?, name.as_bytes());
        }
        assert_eq!(base.read_dir()?.count(), 6);
        Ok(())
    }

    #[test]
    fn launcher47_restarts_verified_executable_and_restores_after_spawn_failure() -> Result<()> {
        let _serial = TEST_UPDATE.lock().unwrap();
        let dir = tempfile::tempdir()?;
        let base = dir.path();
        let launcher = base.join(LAUNCHER);
        let old = std::env::current_exe()?;
        fs::copy(&old, &launcher)?;
        let executable = fs::read(old)?;
        let cache = base.join("cache");
        fs::create_dir(&cache)?;
        let sentinel = cache.join("shader.bin");
        fs::write(&sentinel, b"preserve")?;
        let restart = |path: &Path, backup: &Path| -> Result<()> {
            ensure!(backup.is_file(), "Backup missing before restart");
            let child = crate::platform::command(path)
                .args(["--list", "--format", "terse"])
                .output()?;
            ensure!(child.status.success(), "Fixture failed to start");
            ensure!(
                String::from_utf8_lossy(&child.stdout).contains("launcher47_restarts_verified"),
                "Wrong fixture started"
            );
            Ok(())
        };
        let mut receipt = String::new();
        apply(base, &executable, |path, backup| {
            receipt = super::super::backup_receipt(backup)?;
            restart(path, backup)
        })?;
        assert_eq!(base.read_dir()?.count(), 3);
        assert!(super::super::acknowledge(base, "../escape").is_err());
        super::super::acknowledge(base, &receipt)?;
        assert!(apply(base, b"invalid executable", restart).is_err());
        assert_eq!(fs::read(&launcher)?, executable);
        assert_eq!(base.read_dir()?.count(), 2);
        assert_eq!(fs::read(sentinel)?, b"preserve");
        Ok(())
    }
}
