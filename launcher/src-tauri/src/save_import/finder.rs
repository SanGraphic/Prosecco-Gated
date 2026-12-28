//! Finds saves, the game and an earlier Prosecco on this PC, and brings single
//! slots in. Looking only reads folder names and save headers. The quick look
//! goes where launchers are usually kept; every drive is searched only when
//! the player presses for it, and stops when they say so.

use super::*;
use crate::config::GAME_EXE;
use std::{
    collections::{BTreeSet, HashSet, VecDeque},
    ops::ControlFlow,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::{Duration, Instant},
};

/// How one of their slots stands beside the player's own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Beside {
    Empty,
    Same,
    TheirsNewer,
    YoursNewer,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundSlot {
    slot: Slot,
    label: Option<String>,
    newest: Option<u64>,
    yours: Option<OwnSlot>,
    beside: Beside,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnSlot {
    label: Option<String>,
    newest: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundSaves {
    /// The data folder an import takes.
    path: PathBuf,
    /// The folder's own name, which is what its owner calls it.
    name: String,
    newest: Option<u64>,
    slots: Vec<FoundSlot>,
    /// Every slot is already here, to the byte count and date.
    copy: bool,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Found {
    pub saves: Vec<FoundSaves>,
    /// Folders that hold the game.
    pub games: Vec<PathBuf>,
    /// Data folders of earlier Prosecco copies with settings in them.
    pub settings: Vec<PathBuf>,
    pub folders: u64,
    pub stopped: bool,
}

struct Place {
    root: PathBuf,
    depth: usize,
}

enum Hit {
    Data(PathBuf),
    Launcher(PathBuf),
    Game(PathBuf),
    /// Done with one more folder: a chance to stop.
    Folder,
}

/// Nobody keeps a launcher in these, and they hold most of a drive's folders.
fn skipped(name: &str) -> bool {
    const NAMES: &[&str] = &[
        "windows", "windows.old", "$recycle.bin", "$windows.~bt", "$windows.~ws", "system volume information",
        "recovery", "perflogs", "windowsapps", "winsxs", "node_modules", ".git", ".cargo", ".rustup", "programdata",
        "msocache", "config.msi",
    ];
    NAMES.iter().any(|skip| name.eq_ignore_ascii_case(skip))
}

/// Widest first, so what is near the top turns up first. Never enters links,
/// and never opens a file.
fn walk(places: Vec<Place>, seen: &mut HashSet<PathBuf>, folders: &AtomicU64, mut on: impl FnMut(Hit, &Path) -> ControlFlow<()>) {
    let mut pending: VecDeque<Place> = places.into();
    while let Some(Place { root, depth }) = pending.pop_front() {
        if !seen.insert(root.clone()) {
            continue;
        }
        folders.fetch_add(1, Ordering::Relaxed);
        let mut below = Vec::new();
        let mut stop = ControlFlow::Continue(());
        for entry in entries(&root) {
            let (Ok(kind), name) = (entry.file_type(), entry.file_name()) else { continue };
            let Some(name) = name.to_str() else { continue };
            let hit = if kind.is_dir() && name.eq_ignore_ascii_case(TITLE) {
                Hit::Data(root.clone())
            } else if kind.is_file() && name.eq_ignore_ascii_case("launcher-config.json") {
                Hit::Launcher(root.clone())
            } else if kind.is_file() && name.eq_ignore_ascii_case(GAME_EXE) {
                Hit::Game(root.clone())
            } else {
                if kind.is_dir() && depth > 0 && !skipped(name) {
                    below.push(entry.path());
                }
                continue;
            };
            // The game's own folders hold nothing for us.
            let game = matches!(hit, Hit::Game(_));
            stop = on(hit, &root);
            if game {
                below.clear();
            }
            if game || stop.is_break() {
                break;
            }
        }
        if stop.is_break() || on(Hit::Folder, &root).is_break() {
            return;
        }
        pending.extend(below.into_iter().map(|root| Place { root, depth: depth - 1 }));
    }
}

fn slot_size(storage: &SlotStorage) -> u64 {
    entries(storage.version.as_ref().unwrap_or(&storage.root))
        .filter_map(|e| e.metadata().ok())
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .sum()
}

/// What `inventory` keeps, with each slot's own label and date.
fn detailed(saves: &Path) -> BTreeMap<Slot, (OwnSlot, u64)> {
    let inventory = inventory(saves);
    inventory
        .slots
        .iter()
        .filter_map(|(slot, storage)| {
            let parent = storage.root.parent()?;
            let entry = entries(parent).find(|e| e.path() == storage.root)?;
            let story = story(&entry)?;
            let label = story.label.filter(|l| !l.trim().is_empty());
            Some((slot.clone(), (OwnSlot { label, newest: story.newest }, slot_size(storage))))
        })
        .collect()
}

/// The folder people would name: past `data`, `profile` and the like.
fn folder_name(data: &Path) -> String {
    let plain = ["data", "profile", "app", "bin", "series-s", "launcher"];
    data.ancestors()
        .filter_map(|p| p.file_name()?.to_str())
        .find(|name| !plain.iter().any(|p| name.eq_ignore_ascii_case(p)))
        .map_or_else(|| data.display().to_string(), str::to_owned)
}

fn describe(source: &Path, data_dir: &Path, mine: &BTreeMap<Slot, (OwnSlot, u64)>) -> Option<FoundSaves> {
    // Refuses the player's own folder, also through a link or a mapped drive.
    let saves = separate_source(source, data_dir).ok()?;
    let slots: Vec<_> = detailed(&saves)
        .into_iter()
        .map(|(slot, (theirs, size))| {
            let yours = mine.get(&slot);
            let beside = match yours {
                None => Beside::Empty,
                Some((own, own_size)) if own.newest == theirs.newest && *own_size == size => Beside::Same,
                Some((own, _)) if own.newest < theirs.newest => Beside::TheirsNewer,
                Some(_) => Beside::YoursNewer,
            };
            FoundSlot { slot, label: theirs.label, newest: theirs.newest, yours: yours.map(|y| y.0.clone()), beside }
        })
        .collect();
    (!slots.is_empty()).then(|| FoundSaves {
        path: source.to_owned(),
        name: folder_name(source),
        newest: slots.iter().filter_map(|s| s.newest).max(),
        copy: slots.iter().all(|s| s.beside == Beside::Same),
        slots,
    })
}

fn earlier_settings(folder: &Path, data_dir: &Path) -> Option<PathBuf> {
    if !["prosecco.exe", "prosecco-portable.txt"].iter().any(|name| folder.join(name).is_file()) {
        return None;
    }
    let config = crate::config::Config::read_saved(folder).ok()??;
    let data = Some(config.paths.data_dir).filter(|d| d.is_absolute()).unwrap_or_else(|| folder.join("data"));
    let has = !crate::settings::load(&data).ok()?.is_empty();
    (has && !same_file::is_same_file(&data, data_dir).unwrap_or(false)).then_some(data)
}

/// The game folder an earlier launcher was set to, if the game is still there.
fn configured_game(folder: &Path) -> Option<PathBuf> {
    let text = fs::read_to_string(folder.join("launcher-config.json")).ok()?;
    let value: serde_json::Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    let game = PathBuf::from(value["paths"]["gameDir"].as_str()?);
    (game.is_absolute() && game.join(GAME_EXE).is_file()).then_some(game)
}

fn look(
    data_dir: &Path,
    places: Vec<Place>,
    folders: &AtomicU64,
    mut keep_on: impl FnMut(&Path, &Found) -> bool,
) -> Found {
    let mine = detailed(&data_dir.join(TITLE).join("saves"));
    let (mut found, mut seen, mut known) = (Found::default(), HashSet::new(), HashSet::new());
    walk(places, &mut seen, folders, |hit, at| {
        let mut game = |dir: PathBuf| {
            if !found.games.contains(&dir) {
                found.games.push(dir);
            }
        };
        match hit {
            Hit::Folder => {}
            Hit::Data(dir) => {
                // Two paths can lead to one folder.
                let identity = same_file::Handle::from_path(dir.join(TITLE)).ok();
                if identity.is_none_or(|id| known.insert(id)) {
                    found.saves.extend(describe(&dir, data_dir, &mine));
                }
            }
            Hit::Game(dir) => game(dir),
            Hit::Launcher(dir) => {
                if let Some(dir) = configured_game(&dir) {
                    game(dir);
                }
                found.settings.extend(earlier_settings(&dir, data_dir));
            }
        }
        if keep_on(at, &found) { ControlFlow::Continue(()) } else {
            found.stopped = true;
            ControlFlow::Break(())
        }
    });
    found.saves.sort_by_key(|s| std::cmp::Reverse(s.newest));
    found.folders = folders.load(Ordering::Relaxed);
    found
}

/// Where launchers are usually kept, near ones first.
fn usual_places(base: &Path) -> Vec<Place> {
    let place = |root: PathBuf, depth| Place { root, depth };
    let mut places: Vec<_> = crate::platform::save_candidates()
        .into_iter()
        .map(|(dir, _)| place(dir, 0))
        .collect();
    places.extend(crate::platform::launcher_folders().into_iter().map(|dir| place(dir, 2)));
    if let Some(parent) = base.parent() {
        places.push(place(parent.to_owned(), 3));
    }
    places.extend(crate::platform::personal_folders().into_iter().map(|dir| place(dir, 3)));
    places.extend(crate::platform::fixed_drives().into_iter().map(|dir| place(dir, 3)));
    places
}

const QUICK: Duration = Duration::from_secs(6);

/// The quick look of the first start and the Saves page.
pub(super) fn quick(base: &Path, data_dir: &Path) -> Found {
    let since = Instant::now();
    look(data_dir, usual_places(base), &AtomicU64::new(0), |_, _| since.elapsed() < QUICK)
}

static SEARCHING: AtomicBool = AtomicBool::new(false);
static STOP: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    /// Where it is looking now: a drive, or a folder at its top.
    pub at: String,
    pub folders: u64,
    pub saves: usize,
}

pub(super) fn stop() {
    STOP.store(true, Ordering::Release);
}

/// The whole of every fixed drive. One search at a time.
pub(super) fn everywhere(data_dir: &Path, progress: impl Fn(Progress)) -> Result<Found> {
    search(data_dir, crate::platform::fixed_drives(), progress)
}

fn search(data_dir: &Path, roots: Vec<PathBuf>, progress: impl Fn(Progress)) -> Result<Found> {
    ensure!(!SEARCHING.swap(true, Ordering::AcqRel), "Already looking.");
    struct Done;
    impl Drop for Done {
        fn drop(&mut self) {
            SEARCHING.store(false, Ordering::Release);
        }
    }
    let _done = Done;
    STOP.store(false, Ordering::Release);
    let folders = AtomicU64::new(0);
    let mut told = Instant::now();
    let places = roots.into_iter().map(|root| Place { root, depth: 24 }).collect();
    Ok(look(data_dir, places, &folders, |at, found| {
        if told.elapsed() > Duration::from_millis(200) {
            told = Instant::now();
            let top: PathBuf = at.components().take(3).collect();
            progress(Progress {
                at: top.display().to_string(),
                folders: folders.load(Ordering::Relaxed),
                saves: found.saves.len(),
            });
        }
        !STOP.load(Ordering::Acquire)
    }))
}

/// A folder the player points at: the data folder itself, or anything above
/// or just inside it.
pub(super) fn picked(folder: &Path, data_dir: &Path) -> Found {
    let mut places = vec![Place { root: folder.to_owned(), depth: 5 }];
    for up in folder.ancestors().take(4) {
        if up.file_name().is_some_and(|name| name.eq_ignore_ascii_case(TITLE)) {
            places.extend(up.parent().map(|root| Place { root: root.to_owned(), depth: 0 }));
        }
        if backup::import_tree(up).is_some() {
            let mine = detailed(&data_dir.join(TITLE).join("saves"));
            if let Some(found) = describe(up, data_dir, &mine) {
                return Found { saves: vec![found], ..Found::default() };
            }
        }
    }
    let since = Instant::now();
    look(data_dir, places, &AtomicU64::new(0), |_, _| since.elapsed() < Duration::from_secs(20))
}

/// Takes the picked slots and nothing else. The player's tree as it was stays
/// whole in a backup, so one restore undoes it all.
pub(super) fn bring_in(expected: &ImportPreview, picked: &BTreeSet<Slot>, label: &str) -> Result<Imported> {
    let title = crate::config::data_dir(&expected.data_dir)?.join(TITLE);
    let active = title.join("saves");
    let has = regular_directory(&active)?;
    let from = separate_source(&expected.source, &expected.data_dir)?;
    let (theirs, mine) = (inventory(&from), inventory(&active));
    ensure!(
        *expected == comparison(&expected.source, &expected.data_dir, &theirs, &mine)?,
        "Those saves just changed. Look at them again before bringing them in."
    );
    ensure!(!picked.is_empty(), "Nothing is ticked.");
    ensure!(picked.iter().all(|s| theirs.slots.contains_key(s)), "One of those saves is gone.");
    fs::create_dir_all(&title)?;
    let staging = tempfile::tempdir_in(&title)?;
    let staged = staging.path().join("saves");
    let mut files;
    if has && !mine.slots.is_empty() {
        copy_tree(&active, &staged).context("Copying your saves")?;
        files = 0;
        for slot in picked {
            let folder = staged.join(&slot.profile).join(&slot.title);
            // Yours can be there in the old and the new layout at once.
            for entry in entries(&folder) {
                let path = entry.path();
                if path == save_layout::container_dir(&folder, &slot.name)
                    || legacy_save_name(&path).as_deref() == Some(&slot.name)
                {
                    fs::remove_dir_all(&path).with_context(|| format!("Replacing {}", slot.name))?;
                }
            }
            let root = &theirs.slots[slot].root;
            let to = staged.join(root.strip_prefix(&from)?);
            fs::create_dir_all(to.parent().context("Missing save folder")?)?;
            files += copy_tree(root, &to).with_context(|| format!("Copying {}", slot.name))?;
        }
    } else {
        files = copy_tree(&from, &staged).context("Copying the saves")?;
        for (slot, storage) in &theirs.slots {
            if !picked.contains(slot) {
                fs::remove_dir_all(staged.join(storage.root.strip_prefix(&from)?))?;
            }
        }
    }
    validate_staged_saves(&staged)?;
    let merged = inventory(&staged);
    ensure!(
        picked.iter().chain(mine.slots.keys()).all(|slot| merged.slots.contains_key(slot)),
        "The copy did not check out, so nothing was changed."
    );
    let backup = backup::install(&staged, &title, Reason::Import(label.to_owned()))?;
    Ok(Imported {
        slots: picked.len(),
        files,
        backup_id: backup.map(|b| b.id),
        message: String::new(),
    })
}

/// Copies the settings an earlier Prosecco saved, those this one knows.
pub(super) fn adopt_settings(from: &Path, data_dir: &Path) -> Result<usize> {
    // `load` leaves out what this version does not have.
    let known = crate::settings::load(from)?;
    crate::settings::save(data_dir, &known)?;
    Ok(known.len())
}

#[cfg(test)]
mod tests;
