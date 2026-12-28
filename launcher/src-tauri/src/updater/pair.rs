use super::{ASSET, CORE, swap};
use anyhow::{Context, Result, anyhow, ensure};
use std::{fs, io::Write, path::Path};
use tempfile::NamedTempFile;

fn stage(base: &Path, name: &str, bytes: &[u8]) -> Result<NamedTempFile> {
    let meta = swap::plain_metadata(&base.join(name))?;
    ensure!(meta.is_file() && !bytes.is_empty(), "Invalid {name}");
    let mut file = NamedTempFile::new_in(base)?;
    file.write_all(bytes)?;
    #[cfg(unix)]
    file.as_file().set_permissions(meta.permissions())?;
    file.as_file().sync_all()?;
    Ok(file)
}

// Keep recovery outside TempDir ownership before moving the first original.
// A failed undo must never cause the only remaining original to be removed.
pub(super) fn apply(
    base: &Path,
    launcher: &[u8],
    engine: &[u8],
    restart: impl FnOnce(&Path) -> Result<()>,
) -> Result<()> {
    transaction(base, launcher, engine, || Ok(()), restart)
}

fn transaction(
    base: &Path,
    launcher: &[u8],
    engine: &[u8],
    between: impl FnOnce() -> Result<()>,
    restart: impl FnOnce(&Path) -> Result<()>,
) -> Result<()> {
    ensure!(
        base.is_absolute(),
        "Expected absolute installation directory"
    );
    for dir in base.ancestors() {
        ensure!(
            swap::plain_metadata(dir)?.is_dir(),
            "Invalid installation directory"
        );
    }
    let core = stage(base, CORE, engine)?;
    let app = stage(base, ASSET, launcher)?;
    let backup = tempfile::Builder::new()
        .prefix(".prosecco-pair-")
        .rand_bytes(12)
        .tempdir_in(base)?
        .keep();
    let mut between = Some(between);
    let mut moved = 0;
    let mut installed = 0;
    let result = (|| -> Result<()> {
        for (name, file) in [(CORE, core), (ASSET, app)] {
            if name == ASSET {
                let hook = between.take().context("Duplicate launcher swap")?;
                hook()?;
            }
            let dest = base.join(name);
            swap::move_to_vacant(&dest, &backup.join(name))
                .with_context(|| format!("Backing up {name}"))?;
            moved += 1;
            drop(
                file.persist_noclobber(&dest)
                    .with_context(|| format!("Installing {name}"))?,
            );
            installed += 1;
        }
        restart(&base.join(ASSET))
    })();
    if let Err(error) = result {
        let mut failures = Vec::new();
        for (i, (name, bytes)) in [(CORE, engine), (ASSET, launcher)]
            .into_iter()
            .enumerate()
            .take(moved)
            .rev()
        {
            let dest = base.join(name);
            let original = backup.join(name);
            let undo = if i < installed {
                swap::rollback(&dest, &original, bytes)
            } else {
                swap::move_to_vacant(&original, &dest)
            };
            if let Err(e) = undo {
                failures.push(format!("{name}: {e:#}"));
            }
        }
        if !failures.is_empty() {
            return Err(anyhow!(
                "{error:#}. Recovery required in {}: {}",
                backup.display(),
                failures.join(", ")
            ));
        }
        fs::remove_dir(&backup).context("Pair restored but recovery folder retained")?;
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn perf538_pair_rollback() -> Result<()> {
        for fail in [0, 1, 2] {
            let dir = tempfile::tempdir()?;
            let base = dir.path();
            fs::write(base.join(CORE), b"original engine")?;
            fs::write(base.join(ASSET), b"bridge")?;
            for name in ["cache", "data"] {
                fs::create_dir(base.join(name))?;
                fs::write(base.join(name).join("sentinel"), b"untouched")?;
            }
            let result = transaction(
                base,
                b"new launcher",
                b"new engine",
                || {
                    ensure!(fail != 0, "simulated interruption before launcher");
                    Ok(())
                },
                |path| {
                    assert_eq!(fs::read(path)?, b"new launcher");
                    assert_eq!(fs::read(base.join(CORE))?, b"new engine");
                    ensure!(fail != 1, "simulated restart failure");
                    Ok(())
                },
            );
            assert_eq!(result.is_ok(), fail == 2);
            for name in ["cache", "data"] {
                assert_eq!(fs::read(base.join(name).join("sentinel"))?, b"untouched");
            }
            let old = if fail == 2 {
                assert_eq!(base.read_dir()?.count(), 5);
                let p = base
                    .read_dir()?
                    .flatten()
                    .find(|e| {
                        e.file_name()
                            .to_string_lossy()
                            .starts_with(".prosecco-pair-")
                    })
                    .unwrap()
                    .path();
                assert_eq!(p.read_dir()?.count(), 2);
                p
            } else {
                assert_eq!(base.read_dir()?.count(), 4);
                base.to_owned()
            };
            assert_eq!(fs::read(old.join(CORE))?, b"original engine");
            assert_eq!(fs::read(old.join(ASSET))?, b"bridge");
        }
        Ok(())
    }
}
