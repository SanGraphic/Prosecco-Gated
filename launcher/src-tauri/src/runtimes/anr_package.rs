use super::*;
use std::io::ErrorKind;

pub(crate) const URL: &str =
    "https://github.com/apex-compute/ANR/releases/download/FG-V.B20/anr-fg-V.B20-full.zip";
pub(crate) const PIN: &str = "999e8b08ac177749880d75018bbe02f6d184730bbd3bb13b68633860bf491598";
pub(crate) const ARCHIVE_SIZE: u64 = 11_729_994;
const MEMBER_LIMIT: u64 = 29_950_464;
const TOTAL_LIMIT: u64 = 48 * 1024 * 1024;
const TOP_LEVEL: [&str; 3] = ["OptiScaler", "OptiScaler.ini", "dxgi.dll"];
pub(super) const PACKAGE: Package = Package {
    id: "anr",
    title: "Apex Neural Rendering FG B20",
    detail: "",
    folder: "",
    source: Source::Archive {
        url: URL,
        pin: Some(PIN),
    },
    members: &[],
};

macro_rules! payload {
    ($($path:literal),+ $(,)?) => {
        [$(concat!("OptiScaler/custom/Apex Neural Rendering FG/dlssg/", $path)),+, "OptiScaler.ini", "dxgi.dll"]
    };
}

// The proxy DLL is last so the provider cannot load during staging or while
// the configuration and payload are first being committed.
const MEMBERS: [&str; 32] = payload!(
    "adapters/pack.nrx",
    "kernels/pack.nrx",
    "kernels-portable/pack.nrx",
    "nr_fg.ini",
    "nvngx_dlssg.dll",
    "path_table.json",
    "programs/fg-lite-3840x2160-coopmat-nvidia-blackwell-pq10/pack.nrx",
    "programs/fg-lite-3840x2160-coopmat-nvidia-blackwell-scrgb16/pack.nrx",
    "programs/fg-lite-3840x2160-coopmat-nvidia-blackwell-srgb8/pack.nrx",
    "programs/fg-lite-any-coopmat-nvidia-blackwell-pq10/pack.nrx",
    "programs/fg-lite-any-coopmat-nvidia-blackwell-scrgb16/pack.nrx",
    "programs/fg-lite-any-coopmat-nvidia-blackwell-srgb8/pack.nrx",
    "programs/fg-lite-any-coopmat-pq10/pack.nrx",
    "programs/fg-lite-any-coopmat-scrgb16/pack.nrx",
    "programs/fg-lite-any-coopmat-srgb8/pack.nrx",
    "programs/fg-lite-any-dp4a-pq10/pack.nrx",
    "programs/fg-lite-any-dp4a-scrgb16/pack.nrx",
    "programs/fg-lite-any-dp4a-srgb8/pack.nrx",
    "programs/fg-lite-any-packed-pq10/pack.nrx",
    "programs/fg-lite-any-packed-scrgb16/pack.nrx",
    "programs/fg-lite-any-packed-srgb8/pack.nrx",
    "programs/fg-lite-any-portable-linalg-pq10/pack.nrx",
    "programs/fg-lite-any-portable-linalg-scrgb16/pack.nrx",
    "programs/fg-lite-any-portable-linalg-srgb8/pack.nrx",
    "programs/fg-lite-any-portable-pq10/pack.nrx",
    "programs/fg-lite-any-portable-scrgb16/pack.nrx",
    "programs/fg-lite-any-portable-srgb8/pack.nrx",
    "programs/fg-lite-any-portable-xmx-pq10/pack.nrx",
    "programs/fg-lite-any-portable-xmx-srgb8/pack.nrx",
    "size_table.json",
);

fn check_conflicts(root: &Path) -> Result<()> {
    for name in TOP_LEVEL {
        match fs::symlink_metadata(root.join(name)) {
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
            Ok(_) => bail!("ANR cannot install over existing {name}."),
        }
    }
    Ok(())
}

fn stage_payload(
    input: impl Read + Seek,
    scratch: &Path,
    batch: &InstallBatch,
) -> Result<Vec<NamedTempFile>> {
    let mut archive = ZipArchive::new(input).context("Opening Apex FG archive")?;
    let names: Vec<_> = archive
        .file_names()
        .map(|entry| entry.map(|name| name.into_owned()))
        .collect::<std::result::Result<Vec<_>, _>>()?
        .into_iter()
        .filter(|name| name.starts_with("game/"))
        .collect();
    ensure!(
        names.len() == MEMBERS.len()
            && MEMBERS
                .iter()
                .all(|name| names.contains(&format!("game/{name}"))),
        "Unexpected Apex FG archive contents"
    );
    let mut remaining = TOTAL_LIMIT;
    MEMBERS
        .iter()
        .map(|name| {
            batch.remaining()?;
            let entry_name = format!("game/{name}");
            let mut entry = archive.by_name(&entry_name)?;
            let size = entry.size();
            ensure!(
                entry.is_file()
                    && entry.enclosed_name().as_deref() == Some(Path::new(&entry_name))
                    && entry
                        .unix_mode()
                        .is_none_or(|mode| matches!(mode & 0o170000, 0 | 0o100000))
                    && size > 0
                    && size <= MEMBER_LIMIT
                    && size <= remaining,
                "Invalid Apex FG archive member: {name}"
            );
            remaining -= size;
            let mut file = NamedTempFile::new_in(scratch)?;
            ensure!(
                std::io::copy(&mut entry.by_ref().take(size + 1), &mut file)? == size,
                "Unexpected Apex FG archive member size: {name}"
            );
            file.as_file().sync_all()?;
            Ok(file)
        })
        .collect()
}

fn directory_guard(dir: &Path) -> Result<File> {
    let meta = fs::symlink_metadata(dir)?;
    ensure!(
        meta.is_dir() && crate::adaptive::plain(&meta),
        "ANR requires an ordinary game folder."
    );
    #[cfg(windows)]
    let file = {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
            FILE_SHARE_WRITE,
        };
        File::options()
            .read(true)
            .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE).0)
            .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0)
            .open(dir)?
    };
    #[cfg(not(windows))]
    let file = File::open(dir)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_dir() && crate::adaptive::plain(&meta),
        "ANR requires an ordinary game folder."
    );
    Ok(file)
}

fn open_owned_parents(root: &Path, relative: &Path, dirs: &mut Vec<(PathBuf, File)>) -> Result<()> {
    let mut path = root.to_owned();
    for name in relative
        .parent()
        .context("Missing ANR member parent")?
        .iter()
    {
        path.push(name);
        if !dirs.iter().any(|(dir, _)| *dir == path) {
            fs::create_dir(&path)?;
            match directory_guard(&path) {
                Ok(guard) => dirs.push((path.clone(), guard)),
                Err(error) => {
                    let _ = fs::remove_dir(&path);
                    return Err(error);
                }
            }
        }
    }
    Ok(())
}

fn commit_payload(
    root: &Path,
    staged: Vec<NamedTempFile>,
    batch: &InstallBatch,
    verify_install: impl FnOnce() -> Result<()>,
) -> Result<()> {
    check_conflicts(root)?;
    ensure!(staged.len() == MEMBERS.len(), "Incomplete Apex FG payload");
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    let result = (|| {
        for (name, file) in MEMBERS.into_iter().zip(staged) {
            batch.remaining()?;
            let relative = Path::new(name);
            open_owned_parents(root, relative, &mut dirs)?;
            let path = root.join(relative);
            let identity = same_file::Handle::from_path(file.path())?;
            file.persist_noclobber(&path).map_err(|error| error.error)?;
            files.push((path, identity));
        }
        batch.remaining()?;
        verify_install()
    })();
    if let Err(error) = result {
        let mut failures = Vec::new();
        for (path, owner) in files.into_iter().rev() {
            if fs::symlink_metadata(&path)
                .is_ok_and(|meta| meta.is_file() && crate::adaptive::plain(&meta))
                && same_file::Handle::from_path(&path).is_ok_and(|current| current == owner)
            {
                drop(owner);
                if let Err(error) = fs::remove_file(&path) {
                    failures.push(error);
                }
            }
        }
        for (path, guard) in dirs.into_iter().rev() {
            drop(guard);
            if let Err(error) = fs::remove_dir(&path) {
                failures.push(error);
            }
        }
        if let Some(failure) = failures.first() {
            bail!("{error:#}. ANR rollback incomplete: {failure}");
        }
        return Err(error);
    }
    Ok(())
}

// SHA-256 of the concatenated lowercase SHA-256 hex strings in MEMBERS order,
// for all 31 immutable members. OptiScaler rewrites its INI during play.
// Check the provider separately and back up its exact settings without editing.
const PAYLOAD_PIN: &str = "a2bdcc9936fa525414a4e0eaf3897a83f8fa0b7f42e78327e9f640cedf16df0a";

const FG_DIR: &str = "OptiScaler/custom/Apex Neural Rendering FG/dlssg";

fn session_file(root: &Path, child: &Path) -> Result<bool> {
    if child.parent() != Some(Path::new(FG_DIR)) {
        return Ok(false);
    }
    let Some(name) = child.file_name().and_then(|s| s.to_str()) else { return Ok(false); };
    if name == "anr-vkloader.dll" {
        // ANR copies the Windows Vulkan loader on first use. Never load it.
        let system = crate::platform::system_tool("vulkan-1.dll")?;
        return Ok(hash(File::open(system)?, MEMBER_LIMIT)?
            == hash(File::open(root.join(child))?, MEMBER_LIMIT)?);
    }
    let Some(stamp) = name.strip_prefix("nr_fg-").and_then(|s| s.strip_suffix(".log")) else {
        return Ok(false);
    };
    Ok(stamp.len() == 15 && stamp.bytes().enumerate().all(|(i, b)|
        if i == 8 { b == b'-' } else { b.is_ascii_digit() }))
}

fn inspect_tree(root: &Path, relative: &Path, guards: &mut Vec<File>) -> Result<()> {
    let dir = root.join(relative);
    guards.push(directory_guard(&dir)?);
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let child = relative.join(entry.file_name());
        let meta = fs::symlink_metadata(entry.path())?;
        ensure!(crate::adaptive::plain(&meta), "Redirected OptiScaler entry.");
        if meta.is_dir() && MEMBERS.iter().any(|name| Path::new(name).starts_with(&child) && Path::new(name) != child) {
            inspect_tree(root, &child, guards)?;
        } else {
            ensure!(meta.is_file() && (MEMBERS.iter().any(|name| Path::new(name) == child) || session_file(root, &child)?),
                "Extra OptiScaler content at {}. Keep this custom installation in place.", child.display());
        }
    }
    Ok(())
}

fn verify_payload(root: &Path) -> Result<()> {
    let mut guards = Vec::new();
    inspect_tree(root, Path::new("OptiScaler"), &mut guards)?;
    let mut digest = Sha256::new();
    for name in MEMBERS {
        let path = root.join(name);
        let meta = fs::symlink_metadata(&path)?;
        ensure!(meta.is_file() && crate::adaptive::plain(&meta) && meta.len() <= MEMBER_LIMIT,
            "Unexpected ANR file at {name}.");
        if name == "OptiScaler.ini" {
            crate::anr::check_backup_config(root)?;
        } else {
            digest.update(hash(File::open(path)?, MEMBER_LIMIT)?.as_bytes());
        }
    }
    ensure!(format!("{:x}", digest.finalize()) == PAYLOAD_PIN,
        "Apex B20 files or settings have changed. Automatic removal is unavailable.");
    Ok(())
}

fn move_anr(from: &Path, to: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        use windows::{Win32::Storage::FileSystem::MoveFileW, core::HSTRING};
        // SAFETY: both paths remain valid through this non-replacing move.
        unsafe { MoveFileW(&HSTRING::from(from.as_os_str()), &HSTRING::from(to.as_os_str())) }?;
    }
    #[cfg(not(windows))]
    {
        ensure!(matches!(fs::symlink_metadata(to), Err(e) if e.kind() == ErrorKind::NotFound),
            "ANR destination occupied.");
        fs::rename(from, to)?;
    }
    Ok(())
}

pub(crate) fn uninstall_anr(root: &Path) -> Result<PathBuf> {
    let _root_guard = directory_guard(root)?;
    verify_payload(root)?;
    // Retain the backup even on interruption. Disable the proxy first and
    // restore it last, only after every dependency has been put back.
    let backup = tempfile::Builder::new().prefix("ANR-B20-backup-").tempdir_in(root)?.keep();
    let _backup_guard = directory_guard(&backup)?;
    let mut moved = Vec::new();
    let result: Result<()> = (|| {
        for name in TOP_LEVEL.into_iter().rev() {
            move_anr(&root.join(name), &backup.join(name))?;
            moved.push(name);
        }
        verify_payload(&backup)?;
        check_conflicts(root)
    })();
    if let Err(error) = result {
        for name in moved.into_iter().rev() {
            move_anr(&backup.join(name), &root.join(name))
                .with_context(|| format!("{error:#}. Restore incomplete. Check {}", backup.display()))?;
        }
        return Err(error.context("ANR uninstall stopped. Original files retained"));
    }
    Ok(backup)
}

const TRIAL_FOLDER: &str = "native-anr";

fn trial_root_guards(root: &Path) -> Result<Vec<File>> {
    ensure!(
        root.is_absolute() && !root.components().any(|part| part == std::path::Component::ParentDir),
        "ANR needs an absolute path without parent traversal."
    );
    let parents: Vec<_> = root.ancestors().collect();
    parents.into_iter().rev().map(directory_guard).collect()
}

fn install_trial_payload(trial: &Path, archive: impl Read + Seek) -> Result<()> {
    let _trial_guard = directory_guard(trial)?;
    check_conflicts(trial)?;
    let batch = InstallBatch::new(false);
    let staged = stage_payload(archive, trial, &batch)?;
    commit_payload(trial, staged, &batch, || verify_trial_payload(trial))
}

fn verify_trial_payload(trial: &Path) -> Result<()> {
    verify_payload(trial)?;
    ensure!(
        crate::anr::status(Some(trial)) == crate::anr::State::Apex,
        "Select Apex B20 with its verified OptiScaler FG input before Play."
    );
    Ok(())
}

pub(crate) fn install_trial(root: &Path, archive: &Path) -> Result<()> {
    let _root_guards = trial_root_guards(root)?;
    let _archive_guards = trial_root_guards(archive.parent().context("Missing Apex archive folder")?)?;
    let meta = fs::symlink_metadata(archive)?;
    ensure!(
        meta.is_file() && crate::adaptive::plain(&meta) && meta.len() == ARCHIVE_SIZE,
        "Use the ordinary Apex B20 archive with its verified size."
    );
    // Stage from the very bytes validated here, even if the source path changes.
    let mut bytes = Vec::with_capacity(ARCHIVE_SIZE as usize);
    let input = File::open(archive)?;
    ensure!(input.metadata()?.is_file(), "Apex archive is not a file.");
    input.take(ARCHIVE_SIZE + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 == ARCHIVE_SIZE, "Unexpected Apex B20 archive size.");
    verify(&format!("{:x}", Sha256::digest(&bytes)), PIN, "ANR")?;

    let trial = root.join(TRIAL_FOLDER);
    let created = match fs::create_dir(&trial) {
        Ok(()) => true,
        Err(error) if error.kind() == ErrorKind::AlreadyExists => false,
        Err(error) => return Err(error.into()),
    };
    if let Err(error) = install_trial_payload(&trial, std::io::Cursor::new(bytes)) {
        if created {
            // This only removes a newly created empty directory.
            let _ = fs::remove_dir(&trial);
        }
        return Err(error);
    }
    Ok(())
}

pub(crate) fn verify_trial(root: &Path) -> Result<()> {
    let _root_guards = trial_root_guards(root)?;
    let trial = root.join(TRIAL_FOLDER);
    let _trial_guard = directory_guard(&trial)?;
    // Keep the initial archive commit strict. Only the isolated installed
    // trial can carry OptiScaler's post-session FGInput=auto normalization.
    verify_payload(&trial)?;
    crate::anr::check_trial_restart(&trial)
}

pub(crate) fn remove_trial(root: &Path) -> Result<PathBuf> {
    let _root_guards = trial_root_guards(root)?;
    uninstall_anr(&root.join(TRIAL_FOLDER))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use zip::write::SimpleFileOptions;

    #[test]
    fn anr_uninstall_rejects_custom_tree_before_moving_proxy() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir(root.join("OptiScaler")).unwrap();
        fs::write(root.join("OptiScaler/mod.dll"), b"custom").unwrap();
        fs::write(root.join("dxgi.dll"), b"existing").unwrap();
        let error = uninstall_anr(root).unwrap_err();
        assert!(error.to_string().contains("Extra OptiScaler"));
        assert_eq!(fs::read(root.join("dxgi.dll")).unwrap(), b"existing");
        assert_eq!(fs::read(root.join("OptiScaler/mod.dll")).unwrap(), b"custom");
        assert_eq!(fs::read_dir(root).unwrap().count(), 2);
    }

    #[test]
    fn anr_trial_rejects_wrong_archive_and_preserves_existing_native_files() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let legacy = root.join("native");
        fs::create_dir(&legacy).unwrap();
        fs::write(legacy.join("dxgi.dll"), b"legacy").unwrap();
        let archive = root.join("wrong.zip");
        File::create(&archive).unwrap().set_len(ARCHIVE_SIZE).unwrap();
        assert!(install_trial(root, &archive).is_err());
        assert!(verify_trial(root).is_err());
        assert!(remove_trial(root).is_err());
        assert!(!root.join(TRIAL_FOLDER).exists());
        assert_eq!(fs::read(legacy.join("dxgi.dll")).unwrap(), b"legacy");
    }

    #[test]
    fn anr_trial_leaves_generated_files_and_conflicting_proxy_in_place() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let trial = root.join(TRIAL_FOLDER);
        fs::create_dir(&trial).unwrap();
        fs::write(trial.join("render.pack"), b"generated").unwrap();
        assert!(install_trial_payload(&trial, archive(false)).is_err());
        check_conflicts(&trial).unwrap();
        assert_eq!(fs::read(trial.join("render.pack")).unwrap(), b"generated");
        fs::write(trial.join("dxgi.dll"), b"custom").unwrap();
        assert!(install_trial_payload(&trial, archive(false)).is_err());
        assert!(remove_trial(root).is_err());
        assert_eq!(fs::read(trial.join("dxgi.dll")).unwrap(), b"custom");
    }

    #[test]
    #[ignore = "requires the local official B20 archive and only writes to a temporary folder"]
    fn anr_trial_install_remove_and_reinstall() {
        let archive = PathBuf::from(std::env::var_os("PROSECCO_ANR_TEST_ZIP").unwrap());
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let trial = root.join(TRIAL_FOLDER);
        install_trial(root, &archive).unwrap();
        verify_trial(root).unwrap();
        assert!(!root.join("native").exists());
        fs::write(trial.join("render.pack"), b"generated").unwrap();
        let path = trial.join("OptiScaler.ini");
        let original = fs::read_to_string(&path).unwrap();
        let mut frame_gen = false;
        let mut offset = 0;
        let start = original.split_inclusive('\n').find_map(|line| {
            offset += line.len();
            let row = line.trim_start_matches('\u{feff}').trim();
            if row.starts_with('[') {
                frame_gen = row.eq_ignore_ascii_case("[FrameGen]");
            }
            let (key, value) = row.split_once('=')?;
            (frame_gen && key.trim().eq_ignore_ascii_case("FGInput") && value.trim().eq_ignore_ascii_case("nvngxfg"))
                .then(|| offset - line.len() + line.trim_end().len() - value.trim().len())
        }).unwrap();
        let mut normalized = original;
        normalized.replace_range(start..start + "nvngxfg".len(), "auto");
        fs::write(&path, &normalized).unwrap();
        assert!(verify_trial_payload(&trial).is_err());
        verify_trial(root).unwrap();
        assert_eq!(crate::anr::trial_status(root), crate::anr::State::Apex);
        assert_eq!(fs::read_to_string(&path).unwrap(), normalized);
        let backup = remove_trial(root).unwrap();
        verify_payload(&backup).unwrap();
        assert_eq!(fs::read_to_string(backup.join("OptiScaler.ini")).unwrap(), normalized);
        check_conflicts(&trial).unwrap();
        assert_eq!(fs::read(trial.join("render.pack")).unwrap(), b"generated");
        install_trial(root, &archive).unwrap();
        verify_trial(root).unwrap();
        verify_payload(&backup).unwrap();
        assert_eq!(fs::read_to_string(backup.join("OptiScaler.ini")).unwrap(), normalized);
    }

    #[test]
    #[ignore = "reads a used B20 installation, runs removal only in a disposable copy"]
    fn anr_uninstall_after_use() {
        let used = PathBuf::from(std::env::var_os("PROSECCO_ANR_USED").unwrap());
        verify_payload(&used).unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let copy = scratch.path();
        for name in MEMBERS {
            fs::create_dir_all(copy.join(name).parent().unwrap()).unwrap();
            fs::copy(used.join(name), copy.join(name)).unwrap();
        }
        for entry in fs::read_dir(used.join(FG_DIR)).unwrap() {
            let item = entry.unwrap();
            let rel = Path::new(FG_DIR).join(item.file_name());
            if item.file_type().unwrap().is_file() && session_file(&used,&rel).unwrap() {
                fs::copy(item.path(),copy.join(rel)).unwrap();
            }
        }
        let settings = fs::read(copy.join("OptiScaler.ini")).unwrap();
        let dir = copy.join(FG_DIR);
        let vk = dir.join("anr-vkloader.dll");
        let vkbytes = fs::read(&vk).unwrap();
        fs::write(&vk,b"wrong loader").unwrap();
        assert!(uninstall_anr(copy).is_err());
        fs::write(&vk,&vkbytes).unwrap();
        let extra = dir.join("nr_fg-20261226-123456.log.dll");
        fs::write(&extra,b"extra").unwrap();
        assert!(uninstall_anr(copy).is_err());
        fs::remove_file(&extra).unwrap();
        fs::write(copy.join("OptiScaler.ini"), b"[FrameGen]\nFGInput=auto\nFGNvngxReplacement=Custom\n").unwrap();
        assert!(uninstall_anr(copy).is_err());
        fs::write(copy.join("OptiScaler.ini"),&settings).unwrap();
        let bk = uninstall_anr(copy).unwrap();
        verify_payload(&bk).unwrap();
        check_conflicts(copy).unwrap();
        assert_eq!(fs::read(bk.join("OptiScaler.ini")).unwrap(),settings);
        assert_eq!(fs::read(bk.join(FG_DIR).join("anr-vkloader.dll")).unwrap(),vkbytes);
        assert!(fs::read_dir(bk.join(FG_DIR)).unwrap().any(|p| p.unwrap().file_name().to_string_lossy().ends_with(".log")));
    }

    #[test]
    #[ignore = "requires the local official B20 archive"]
    fn anr_package_local_archive_installs_for_native_only() {
        let path = std::env::var_os("PROSECCO_ANR_TEST_ZIP").expect("ANR B20 ZIP");
        let mut archive = File::open(path).unwrap();
        assert_eq!(archive.metadata().unwrap().len(), ARCHIVE_SIZE);
        verify(&hash(&mut archive, ARCHIVE_SIZE).unwrap(), PIN, "ANR").unwrap();
        archive.rewind().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let root = crate::anr::folder(temp.path(), true, true).unwrap();
        let batch = InstallBatch::new(false);
        let staged = stage_payload(archive, temp.path(), &batch).unwrap();
        commit_payload(&root, staged, &batch, || {
            ensure!(crate::anr::renderer_status(Some(temp.path()),true)==crate::anr::State::Apex);
            Ok(())
        }).unwrap();
        assert_eq!(crate::anr::renderer_status(Some(temp.path()),false),crate::anr::State::Missing);
        assert!(check_conflicts(&root).is_err());
        assert!(!root.join("install.cmd").exists());
        let extra = root.join("OptiScaler/extra.dll");
        fs::write(&extra, b"custom").unwrap();
        assert!(uninstall_anr(&root).is_err());
        assert_eq!(fs::read(&extra).unwrap(), b"custom");
        fs::remove_file(extra).unwrap();
        let member = root.join(MEMBERS[0]);
        let bytes = fs::read(&member).unwrap();
        fs::write(&member, b"changed").unwrap();
        assert!(uninstall_anr(&root).is_err());
        assert!(root.join("dxgi.dll").is_file());
        fs::write(member, bytes).unwrap();
        verify_payload(&root).unwrap();
        let ini = root.join("OptiScaler.ini");
        let text = fs::read_to_string(&ini).unwrap().replace(
            "FGNvngxReplacement=Apex Neural Rendering FG", "FGNvngxReplacement=None");
        fs::write(&ini, &text).unwrap();
        let backup = uninstall_anr(&root).unwrap();
        check_conflicts(&root).unwrap();
        assert_eq!(fs::read_to_string(backup.join("OptiScaler.ini")).unwrap(), text);
        verify_payload(&backup).unwrap();
    }

    fn archive(extra_game_member: bool) -> Cursor<Vec<u8>> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for path in MEMBERS
            .map(|name| format!("game/{name}"))
            .into_iter()
            .chain(
                ["install.cmd".into()]
                    .into_iter()
                    .chain(extra_game_member.then(|| "game/another.dll".into())),
            )
        {
            zip.start_file(path, SimpleFileOptions::default()).unwrap();
            zip.write_all(b"fixture").unwrap();
        }
        zip.finish().unwrap()
    }

    #[test]
    fn anr_package_rejects_extra_game_members_but_ignores_scripts() {
        let scratch = tempfile::tempdir().unwrap();
        let batch = InstallBatch::new(false);
        assert!(stage_payload(archive(true), scratch.path(), &batch).is_err());
        let staged = stage_payload(archive(false), scratch.path(), &batch).unwrap();
        commit_payload(scratch.path(), staged, &batch, || Ok(())).unwrap();
        assert!(!scratch.path().join("install.cmd").exists());
        assert_eq!(
            fs::read(scratch.path().join("dxgi.dll")).unwrap(),
            b"fixture"
        );
    }

    #[test]
    fn anr_package_preserves_existing_proxy_and_rolls_back_after_failed_verification() {
        let root = tempfile::tempdir().unwrap();
        let batch = InstallBatch::new(false);
        let proxy = root.path().join("dxgi.dll");
        fs::write(&proxy, b"existing mod").unwrap();
        let staged = stage_payload(archive(false), root.path(), &batch).unwrap();
        assert!(commit_payload(root.path(), staged, &batch, || panic!()).is_err());
        assert_eq!(fs::read(&proxy).unwrap(), b"existing mod");
        fs::remove_file(&proxy).unwrap();
        let staged = stage_payload(archive(false), root.path(), &batch).unwrap();
        let error = commit_payload(root.path(), staged, &batch, || {
            bail!("verification fixture")
        });
        assert!(
            error
                .unwrap_err()
                .to_string()
                .contains("verification fixture")
        );
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }
}
