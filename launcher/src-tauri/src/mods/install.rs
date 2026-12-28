//! Installs a mod from the zip its author made, keeps a list of which files
//! are whose, and takes a mod out again without touching anything else.
//! Nothing in a zip is ever run or loaded here.

use super::*;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::{Read, Seek},
    time::{SystemTime, UNIX_EPOCH},
};
use zip::ZipArchive;

const LIST: &str = "installed-mods.json";
/// What an author can put at the top of a zip to say what it is.
const MANIFEST: &str = "prosecco-mod.json";
const KEPT: &str = "removed-mods";
const PAPERS: &str = "about";
const MAX_FILES: usize = 4000;
const MAX_BYTES: u64 = 1 << 30;
/// Left out of every install: the launcher places the files, so nothing in a
/// zip needs to run.
const NOT_WANTED: &[&str] = &["exe", "bat", "cmd", "ps1", "vbs", "msi", "scr", "com", "sh", "lnk", "reg"];

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct About {
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    /// One line on what it does.
    pub what: String,
    /// Other mods that have to be there, by id: "vicehook".
    pub needs: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Installed {
    #[serde(flatten)]
    pub about: About,
    /// Seconds since 1970.
    pub added: u64,
    /// Of the zip it came from.
    pub sha256: String,
    /// A drive with it on has ended well.
    pub proven: bool,
    /// Below the mods folder, with `/`.
    pub files: Vec<String>,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledMod {
    #[serde(flatten)]
    pub entry: Installed,
    pub enabled: bool,
    /// Files that are gone, by hand or by another program.
    pub missing: usize,
    pub lacks: Vec<String>,
    /// The installed mods that stop working without this one.
    pub needed_by: Vec<String>,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Offer {
    pub about: About,
    /// Of the zip, so that what is installed is what was shown.
    pub sha256: String,
    pub files: usize,
    pub bytes: u64,
    /// The parts that run inside the game.
    pub programs: Vec<String>,
    pub left_out: Vec<String>,
    pub lacks: Vec<String>,
    /// The version that is there now.
    pub replaces: Option<String>,
}

fn list_path(config: &Config) -> Result<PathBuf> {
    Ok(runner(config)?.join(LIST))
}

fn installed(config: &Config) -> Result<Vec<Installed>> {
    match read_optional(&list_path(config)?, 4 << 20)? {
        Some(bytes) => {
            let list: Vec<Installed> = serde_json::from_slice(&bytes).context("Reading the list of installed mods")?;
            // The list is a plain file anyone can edit: trust no path in it.
            ensure!(list.iter().flat_map(|m| &m.files).all(|f| safe_path(f)), "The list of installed mods is damaged.");
            Ok(list)
        }
        None => Ok(Vec::new()),
    }
}

fn save_list(config: &Config, list: &[Installed]) -> Result<()> {
    crate::settings::atomic_write(&list_path(config)?, &serde_json::to_vec_pretty(list)?)
}

fn safe_path(path: &str) -> bool {
    !path.is_empty() && path.len() < 200 && path.split('/').all(safe_name)
}

fn is_program(path: &str) -> bool {
    native_kind(path).is_some()
}

fn on_disk(root: &Path, file: &str) -> Option<(PathBuf, bool)> {
    let path = root.join(file);
    if path.is_file() {
        return Some((path, true));
    }
    ["disabled", "off"]
        .iter()
        .map(|end| root.join(format!("{file}.{end}")))
        .find(|p| p.is_file())
        .map(|p| (p, false))
}

/// Which of `needs` nothing here answers: an installed mod by id, or a file
/// of that name placed by hand.
fn lacking(root: &Path, list: &[Installed], needs: &[String]) -> Vec<String> {
    needs
        .iter()
        .filter(|need| {
            !list.iter().any(|m| m.about.id == **need)
                && !["dll", "asi"].iter().any(|ext| on_disk(root, &format!("{need}.{ext}")).is_some())
        })
        .cloned()
        .collect()
}

pub fn overview(config: &Config) -> Result<Vec<InstalledMod>> {
    let root = runner(config)?.join("mods");
    let list = installed(config)?;
    Ok(list
        .iter()
        .map(|entry| {
            let found: Vec<_> = entry.files.iter().map(|f| (f, on_disk(&root, f))).collect();
            InstalledMod {
                enabled: found.iter().filter(|(f, _)| is_program(f)).any(|(_, at)| at.as_ref().is_some_and(|a| a.1)),
                missing: found.iter().filter(|(_, at)| at.is_none()).count(),
                lacks: lacking(&root, &list, &entry.about.needs),
                needed_by: list.iter().filter(|m| m.about.needs.contains(&entry.about.id)).map(|m| m.about.name.clone()).collect(),
                entry: entry.clone(),
            }
        })
        .collect())
}

fn id_of(name: &str) -> String {
    let id: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .collect();
    id.split('-').filter(|part| !part.is_empty()).collect::<Vec<_>>().join("-").chars().take(60).collect()
}

/// Licences and notes belong to the copy. Every zip calls them the same, so
/// each mod's go in a folder of its own.
fn is_paper(file: &str) -> bool {
    let name = file.to_ascii_lowercase();
    ["license", "licence", "copying", "notice", "credits", "readme", "changelog"].iter().any(|word| name.starts_with(word))
}

/// "ViceHook-0.31.0-windows-x64" is ViceHook, version 0.31.0.
fn from_file_name(stem: &str) -> About {
    let parts: Vec<_> = stem.split(['-', '_', ' ']).filter(|p| !p.is_empty()).collect();
    let version = |p: &str| {
        let digits = p.trim_start_matches(['v', 'V']);
        digits.starts_with(|c: char| c.is_ascii_digit()) && digits.contains('.')
    };
    let at = parts.iter().position(|p| version(p)).filter(|at| *at > 0);
    About {
        name: parts[..at.unwrap_or(parts.len())].join(" "),
        version: at.map_or(String::new(), |at| parts[at].trim_start_matches(['v', 'V']).to_owned()),
        ..About::default()
    }
}

fn tidy(text: &str, most: usize) -> String {
    text.chars().filter(|c| !c.is_control()).take(most).collect::<String>().trim().to_owned()
}

struct Package {
    archive: ZipArchive<fs::File>,
    about: About,
    sha256: String,
    /// Path below the mods folder, and the entry it comes from.
    files: BTreeMap<String, usize>,
    left_out: Vec<String>,
    bytes: u64,
}

fn open(path: &Path) -> Result<Package> {
    open_as(path, None)
}

/// `known`: what the list says about it, over what the zip says itself.
fn open_as(path: &Path, known: Option<About>) -> Result<Package> {
    let mut file = fs::File::open(path).with_context(|| format!("Opening {}", path.display()))?;
    ensure!(file.metadata()?.len() <= MAX_BYTES, "That file is too big for a mod.");
    let mut hash = Sha256::new();
    io::copy(&mut file, &mut hash)?;
    file.rewind()?;
    let mut archive = ZipArchive::new(file).context("That is not a zip file Prosecco can open.")?;
    ensure!(archive.len() <= MAX_FILES, "There are too many files in it.");
    let mut names = Vec::new();
    let mut bytes = 0u64;
    for index in 0..archive.len() {
        let entry = archive.by_index(index)?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name()?.replace('\\', "/");
        // One bad path is reason enough not to trust the rest.
        ensure!(safe_path(&name) && !entry.is_symlink(), "It contains a file with an unsafe name, so it was not opened.");
        bytes = bytes.saturating_add(entry.size());
        names.push((name, index));
    }
    ensure!(bytes <= MAX_BYTES, "Unpacked, it is too big for a mod.");
    // The folder that holds the first program is what belongs in `mods`:
    // `bin/x.dll`, `mods/x.asi` and `Name 1.0/mods/x.asi` all mean `x`.
    let root = names
        .iter()
        .filter(|(name, _)| is_program(name))
        .map(|(name, _)| name.rsplit_once('/').map_or("", |(dir, _)| dir).to_owned())
        .min_by_key(|dir| (if dir.is_empty() { 0 } else { 1 + dir.matches('/').count() }, dir.clone()))
        .context("There is no mod in that zip: no .dll or .asi file.")?;
    let below = |name: &str| if root.is_empty() { Some(name.to_owned()) } else { name.strip_prefix(&format!("{root}/")).map(str::to_owned) };
    let mut about = from_file_name(&path.file_stem().unwrap_or_default().to_string_lossy());
    let (mut files, mut papers, mut left_out, mut seen) = (BTreeMap::new(), Vec::new(), Vec::new(), HashSet::new());
    for (name, index) in names {
        let (dir, file) = name.rsplit_once('/').unwrap_or(("", &name));
        if file == MANIFEST {
            let mut text = String::new();
            archive.by_index(index)?.take(64 << 10).read_to_string(&mut text)?;
            let stated: About = serde_json::from_str(&text).context("Its description file is damaged.")?;
            ensure!(!stated.name.trim().is_empty(), "Its description file has no name in it.");
            about = stated;
            continue;
        }
        // Beside the programs, or in a folder around them.
        if is_paper(file) && !is_program(file) && (dir.is_empty() || root == dir || root.starts_with(&format!("{dir}/"))) {
            papers.push((file.to_owned(), index));
            continue;
        }
        let unwanted = file.rsplit_once('.').is_some_and(|(_, ext)| NOT_WANTED.iter().any(|n| ext.eq_ignore_ascii_case(n)));
        match below(&name).filter(|_| !unwanted) {
            Some(path) => {
                ensure!(!runtime_file(file), "It wants to replace {file}, which belongs to Prosecco or Windows.");
                ensure!(seen.insert(path.to_lowercase()), "It contains {path} twice.");
                files.insert(path, index);
            }
            None => left_out.push(name),
        }
    }
    let mut about = known.unwrap_or(about);
    about.name = tidy(&about.name, 60);
    about.version = tidy(&about.version, 24);
    about.author = tidy(&about.author, 60);
    about.what = tidy(&about.what, 160);
    about.id = id_of(if about.id.is_empty() { &about.name } else { &about.id });
    about.needs = about.needs.iter().map(|n| id_of(n)).filter(|n| !n.is_empty() && *n != about.id).take(8).collect();
    ensure!(!about.id.is_empty(), "It has no usable name.");
    for (file, index) in papers {
        files.entry(format!("{PAPERS}/{}/{file}", about.id)).or_insert(index);
    }
    Ok(Package { archive, about, sha256: format!("{:x}", hash.finalize()), files, left_out, bytes })
}

/// What a zip holds and would do. Changes nothing.
pub fn inspect(config: &Config, path: &Path) -> Result<Offer> {
    let package = open(path)?;
    let list = installed(config)?;
    let root = runner(config)?.join("mods");
    free_to_use(&root, &list, &package)?;
    Ok(Offer {
        sha256: package.sha256,
        files: package.files.len(),
        bytes: package.bytes,
        programs: package.files.keys().filter(|f| is_program(f)).cloned().collect(),
        left_out: package.left_out,
        lacks: lacking(&root, &list, &package.about.needs),
        replaces: list.iter().find(|m| m.about.id == package.about.id).map(|m| m.about.version.clone()),
        about: package.about,
    })
}

/// Another mod's files, and files someone placed by hand, stay theirs.
fn free_to_use(root: &Path, list: &[Installed], package: &Package) -> Result<()> {
    let own = list.iter().find(|m| m.about.id == package.about.id);
    for file in package.files.keys() {
        let same = |f: &String| f.eq_ignore_ascii_case(file);
        if let Some(other) = list.iter().find(|m| m.about.id != package.about.id && m.files.iter().any(same)) {
            bail!("{} already uses {file}. Remove that one first.", other.about.name);
        }
        if !own.is_some_and(|m| m.files.iter().any(same)) && on_disk(root, file).is_some() {
            bail!("There is already a {file} in the mods folder that was put there by hand. Move it away first.");
        }
    }
    Ok(())
}

/// Moves files between two folders and puts them all back if one fails.
struct Moves(Vec<(PathBuf, PathBuf)>);

impl Moves {
    fn add(&mut self, from: PathBuf, to: PathBuf) -> Result<()> {
        create_dir(to.parent().context("Missing folder")?)?;
        move_file(&from, &to)?;
        self.0.push((from, to));
        Ok(())
    }
    fn undo(self) {
        for (from, to) in self.0.into_iter().rev() {
            if let Err(error) = move_file(&to, &from) {
                eprintln!("Could not put {} back: {error:#}", from.display());
            }
        }
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Where a removed or replaced mod waits, one per mod: the last one.
fn kept_folder(config: &Config, id: &str) -> Result<PathBuf> {
    let dir = runner(config)?.join(KEPT);
    create_dir(&dir)?;
    let dir = dir.join(id_of(id));
    if check_dir(&dir)? {
        fs::remove_dir_all(&dir).with_context(|| format!("Clearing {}", dir.display()))?;
    }
    create_dir(&dir)?;
    Ok(dir)
}

pub fn install(config: &Config, path: &Path, sha256: &str) -> Result<Installed> {
    let package = open(path)?;
    ensure!(package.sha256 == sha256, "That file changed since you looked at it. Add it again.");
    place(config, package)
}

fn place(config: &Config, mut package: Package) -> Result<Installed> {
    let mut list = installed(config)?;
    let base = runner(config)?.to_owned();
    let root = base.join("mods");
    free_to_use(&root, &list, &package)?;
    create_dir(&root)?;
    let staging = tempfile::tempdir_in(&base)?;
    let mut budget = MAX_BYTES;
    for (file, index) in &package.files {
        let to = staging.path().join(file);
        fs::create_dir_all(to.parent().context("Missing folder")?)?;
        // A zip can say one size and hold another.
        let wrote = io::copy(&mut package.archive.by_index(*index)?.take(budget + 1), &mut fs::File::create_new(&to)?)?;
        budget = budget.checked_sub(wrote).context("Unpacked, it is too big for a mod.")?;
    }
    let mut moves = Moves(Vec::new());
    let entry = Installed {
        about: package.about,
        added: now(),
        sha256: package.sha256,
        proven: false,
        files: package.files.into_keys().collect(),
    };
    let mut swap = || -> Result<()> {
        // What the player switched off stays off through an update.
        let mut off = HashSet::new();
        let mut all_off = false;
        if let Some(old) = list.iter().find(|m| m.about.id == entry.about.id) {
            let kept = kept_folder(config, &old.about.id)?;
            let mut any_on = false;
            for file in &old.files {
                if let Some((at, on)) = on_disk(&root, file) {
                    any_on |= on && is_program(file);
                    if !on {
                        off.insert(file.to_lowercase());
                    }
                    moves.add(at, kept.join(file))?;
                }
            }
            all_off = !any_on && !off.is_empty();
        }
        for file in &entry.files {
            let parked = is_program(file) && (all_off || off.contains(&file.to_lowercase()));
            let to = if parked { root.join(format!("{file}.disabled")) } else { root.join(file) };
            moves.add(staging.path().join(file), to)?;
        }
        list.retain(|m| m.about.id != entry.about.id);
        list.push(entry.clone());
        save_list(config, &list)
    };
    if let Err(error) = swap() {
        moves.undo();
        return Err(error.context("Nothing was changed."));
    }
    Ok(entry)
}

/// Takes the mod's own files out and keeps them in `removed-mods`.
pub fn remove(config: &Config, id: &str) -> Result<PathBuf> {
    let mut list = installed(config)?;
    let entry = list.iter().find(|m| m.about.id == id).context("That mod is not installed.")?.clone();
    let root = runner(config)?.join("mods");
    let kept = kept_folder(config, id)?;
    let mut moves = Moves(Vec::new());
    let mut take = || -> Result<()> {
        for file in &entry.files {
            if let Some((at, _)) = on_disk(&root, file) {
                moves.add(at, kept.join(file))?;
            }
        }
        list.retain(|m| m.about.id != id);
        save_list(config, &list)
    };
    if let Err(error) = take() {
        moves.undo();
        return Err(error.context("Nothing was changed."));
    }
    // Folders only this mod used are empty now. `remove_dir` leaves any other.
    let mut folders: Vec<_> = entry.files.iter().flat_map(|f| Path::new(f).ancestors().skip(1)).filter(|p| !p.as_os_str().is_empty()).collect();
    folders.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
    folders.dedup();
    for folder in folders {
        let _ = fs::remove_dir(root.join(folder));
    }
    Ok(kept)
}

/// Every program of the mod at once, so it is never half on.
pub fn switch(config: &Config, id: &str, enabled: bool) -> Result<()> {
    let list = installed(config)?;
    let entry = list.iter().find(|m| m.about.id == id).context("That mod is not installed.")?;
    let root = runner(config)?.join("mods");
    let mut moves = Moves(Vec::new());
    for file in entry.files.iter().filter(|f| is_program(f)) {
        let Some((at, on)) = on_disk(&root, file) else { continue };
        if on == enabled {
            continue;
        }
        let to = if enabled { root.join(file) } else { root.join(format!("{file}.disabled")) };
        if let Err(error) = moves.add(at, to) {
            moves.undo();
            return Err(error);
        }
    }
    Ok(())
}

/// Zips put here, by Prosecco or by the player, are on the list too.
pub const WAITING: &str = "mod packages";

/// A mod that is one press away, fetched from its author when someone asks.
/// Only this exact file is accepted, whoever serves it.
pub struct Known {
    id: &'static str,
    name: &'static str,
    version: &'static str,
    author: &'static str,
    what: &'static str,
    page: &'static str,
    /// The same file, in the places its author puts it.
    zips: &'static [&'static str],
    bytes: u64,
    sha256: &'static str,
}

const KNOWN: &[Known] = &[Known {
    id: "vicehook",
    name: "ViceHook",
    version: "0.31.0",
    author: "Ethan Aldrich",
    what: "Runs Lua and .asi mods, and has a menu of its own on F4.",
    page: "https://vicehook.com/",
    zips: &[
        "https://vicehook.com/releases/v0.31.0/ViceHook-0.31.0-windows-x64.zip",
        "https://github.com/0x000NULL/vicehook/releases/download/v0.31.0/ViceHook-0.31.0-windows-x64.zip",
    ],
    bytes: 16_602_907,
    sha256: "f28c4b142b94ff1127463a40ebeed7840bb9ad4f5985aed4bb51d05098b0f367",
}];

impl Known {
    fn about(&self) -> About {
        About {
            id: self.id.into(),
            name: self.name.into(),
            version: self.version.into(),
            author: self.author.into(),
            what: self.what.into(),
            needs: Vec::new(),
        }
    }
}

/// Fetches a listed mod. The checksum is looked at when it is opened.
pub fn fetch(known: &Known) -> Result<tempfile::TempPath> {
    let client = crate::updater::client(true)?;
    let mut last = None;
    for url in known.zips {
        let attempt = || -> Result<tempfile::TempPath> {
            let mut file = tempfile::NamedTempFile::new()?;
            let response = client.get(*url).send()?.error_for_status()?;
            let got = io::copy(&mut response.take(known.bytes + 1), &mut file)?;
            ensure!(got == known.bytes, "it sent a different file");
            Ok(file.into_temp_path())
        };
        match attempt() {
            Ok(file) => return Ok(file),
            Err(error) => last = Some(error),
        }
    }
    Err(last.context("There is no address for it.")?)
        .with_context(|| format!("{} could not be fetched from {}. With its zip at hand, add that instead.", known.name, known.page))
}

type Fetch<'a> = &'a dyn Fn(&Known) -> Result<tempfile::TempPath>;

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    New,
    Installed,
    /// Another version is there.
    Update,
    /// Its files are in the mods folder, but were not put there from here.
    ByHand,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Listed {
    #[serde(flatten)]
    pub about: About,
    pub state: State,
    /// Where it is fetched from. None: its zip is on this PC.
    pub page: Option<&'static str>,
    /// Of the zip.
    pub bytes: u64,
    /// What goes in with it, by name.
    pub brings: Vec<String>,
    /// What it needs that is not on the list.
    pub lacks: Vec<String>,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Shelf {
    pub mods: Vec<Listed>,
    /// Installed just now by the automatic option, by name.
    pub installed: Vec<String>,
    pub problems: Vec<String>,
}

struct Zip {
    name: String,
    path: PathBuf,
    about: About,
    sha256: String,
    bytes: u64,
}

fn zips(config: &Config, problems: &mut Vec<String>) -> Result<Vec<Zip>> {
    let dir = runner(config)?.join(WAITING);
    if !check_dir(&dir)? {
        return Ok(Vec::new());
    }
    let mut paths: Vec<_> = fs::read_dir(&dir)?.flatten().map(|e| e.path()).filter(|p| ext_is(&p.to_string_lossy(), "zip")).collect();
    paths.sort();
    let mut out: Vec<Zip> = Vec::new();
    for path in paths {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        match open(&path) {
            Ok(package) if out.iter().any(|z| z.about.id == package.about.id) => {
                problems.push(format!("{name}: {} is in {WAITING} twice.", package.about.name));
            }
            Ok(package) => out.push(Zip {
                bytes: fs::metadata(&path)?.len(),
                about: package.about,
                sha256: package.sha256,
                name,
                path,
            }),
            Err(error) => problems.push(format!("{name}: {error}")),
        }
    }
    out.sort_by_key(|z| z.about.needs.len());
    Ok(out)
}

/// Everything one press away, ready first.
pub fn shelf(config: &Config) -> Result<Shelf> {
    let mut out = Shelf::default();
    let zips = zips(config, &mut out.problems)?;
    let list = installed(config)?;
    let root = runner(config)?.join("mods");
    let has = |id: &str| zips.iter().find(|z| z.about.id == id).map(|z| z.about.name.clone()).or_else(|| KNOWN.iter().find(|k| k.id == id).map(|k| k.name.into()));
    let entries = zips
        .iter()
        .map(|z| (z.about.clone(), z.sha256.as_str(), None, z.bytes))
        .chain(KNOWN.iter().filter(|k| !zips.iter().any(|z| z.about.id == k.id)).map(|k| (k.about(), k.sha256, Some(k.page), k.bytes)));
    for (about, sha256, page, bytes) in entries {
        let state = match list.iter().find(|m| m.about.id == about.id) {
            Some(there) if there.sha256 == sha256 => State::Installed,
            Some(_) => State::Update,
            None if lacking(&root, &[], std::slice::from_ref(&about.id)).is_empty() => State::ByHand,
            None => State::New,
        };
        let (brings, lacks) = lacking(&root, &list, &about.needs).into_iter().partition::<Vec<_>, _>(|need| has(need).is_some());
        out.mods.push(Listed { brings: brings.iter().filter_map(|need| has(need)).collect(), about, state, page, bytes, lacks });
    }
    Ok(out)
}

/// Installs a listed mod, and first whatever it needs. Returns the names.
pub fn add(config: &Config, id: &str, fetch: Fetch) -> Result<Vec<String>> {
    let zips = zips(config, &mut Vec::new())?;
    let mut done = Vec::new();
    bring(config, &zips, id, fetch, &mut Vec::new(), &mut done)?;
    Ok(done)
}

fn bring(config: &Config, zips: &[Zip], id: &str, fetch: Fetch, on_the_way: &mut Vec<String>, done: &mut Vec<String>) -> Result<()> {
    ensure!(!on_the_way.iter().any(|w| w == id), "These mods need each other in a circle.");
    let entry = if let Some(zip) = zips.iter().find(|z| z.about.id == id) {
        on_the_way.push(id.to_owned());
        for need in lacking(&runner(config)?.join("mods"), &installed(config)?, &zip.about.needs) {
            bring(config, zips, &need, fetch, on_the_way, done).with_context(|| format!("{} needs {need}.", zip.about.name))?;
        }
        on_the_way.pop();
        install(config, &zip.path, &zip.sha256)?
    } else {
        let known = KNOWN.iter().find(|k| k.id == id).context("It is not on the list. Add its zip first.")?;
        let file = fetch(known)?;
        let package = open_as(&file, Some(known.about()))?;
        ensure!(package.sha256 == known.sha256, "What came from {} is not the file its author released, so it was not installed.", known.page);
        place(config, package)?
    };
    done.push(entry.about.name);
    Ok(())
}

/// For players who switched automatic installing on: every zip in
/// `mod packages` once. One that was removed since stays removed.
pub fn automatic(config: &Config, fetch: Fetch) -> Result<Shelf> {
    let mut out = Shelf::default();
    let zips = zips(config, &mut Vec::new())?;
    let done_path = runner(config)?.join(WAITING).join(".installed.json");
    let before: BTreeMap<String, String> =
        if zips.is_empty() { None } else { read_optional(&done_path, 1 << 20)? }.and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let mut done = before.clone();
    for zip in &zips {
        if done.get(&zip.name) == Some(&zip.sha256) {
            continue;
        }
        if !installed(config)?.iter().any(|m| m.about.id == zip.about.id && m.sha256 == zip.sha256) {
            match add(config, &zip.about.id, fetch) {
                Ok(names) => out.installed.extend(names),
                Err(error) => {
                    out.problems.push(format!("{}: {error:#}", zip.about.name));
                    continue;
                }
            }
        }
        done.insert(zip.name.clone(), zip.sha256.clone());
    }
    if done != before {
        crate::settings::atomic_write(&done_path, &serde_json::to_vec(&done)?)?;
    }
    let after = shelf(config)?;
    out.problems.extend(after.problems);
    out.mods = after.mods;
    Ok(out)
}

/// A drive ended well: the mods that were on are no longer suspects.
pub fn drove_well(config: &Config) -> Result<()> {
    let root = runner(config)?.join("mods");
    let mut list = installed(config)?;
    let mut changed = false;
    for entry in list.iter_mut().filter(|m| !m.proven) {
        if entry.files.iter().any(|f| is_program(f) && on_disk(&root, f).is_some_and(|(_, on)| on)) {
            entry.proven = true;
            changed = true;
        }
    }
    if changed { save_list(config, &list) } else { Ok(()) }
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Suspect {
    /// None for a file placed by hand.
    pub id: Option<String>,
    pub name: String,
    /// The crash was inside its own code. Otherwise it is only new since the
    /// last drive that ended well.
    pub sure: bool,
}

/// Which mods a crash points at, given the module it happened in.
pub fn suspects(config: &Config, module: Option<&str>) -> Result<Vec<Suspect>> {
    let root = runner(config)?.join("mods");
    let list = installed(config)?;
    if let Some(module) = module.filter(|m| is_program(m) && safe_name(m)) {
        let owner = list.iter().find(|m| m.files.iter().any(|f| f.rsplit('/').next().is_some_and(|f| f.eq_ignore_ascii_case(module))));
        if let Some(owner) = owner {
            return Ok(vec![Suspect { id: Some(owner.about.id.clone()), name: owner.about.name.clone(), sure: true }]);
        }
        if root.join(module).is_file() {
            return Ok(vec![Suspect { id: None, name: module.into(), sure: true }]);
        }
    }
    Ok(list
        .iter()
        .filter(|m| !m.proven && m.files.iter().any(|f| is_program(f) && on_disk(&root, f).is_some_and(|(_, on)| on)))
        .map(|m| Suspect { id: Some(m.about.id.clone()), name: m.about.name.clone(), sure: false })
        .collect())
}

#[cfg(test)]
mod tests;
