use anyhow::{Context, Result, anyhow, ensure};
use reqwest::{blocking::Client, redirect::Policy};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{fs::File, io::Read, path::Path, time::Duration};
use tauri::{AppHandle, Emitter};
mod pair;
mod swap;
const MAX_RELEASE_MEMBER: u64 = 128 * 1024 * 1024;
pub const CURRENT_VERSION: &str = env!("PROSECCO_LAUNCHER_VERSION");
const REPO: &str = "prosseco/Prosecco";
const HUB: &str = "https://git.gtahub.st";
mod gtahub;
const ASSET: &str = "Prosecco-Launcher.exe";
pub(crate) fn installed_build_id(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_RELEASE_MEMBER {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_RELEASE_MEMBER + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 != meta.len() {
        return None;
    }
    let expected = concat!("VODKA-BUILD-ID:", env!("VODKA_BUILD_ID"), ";").as_bytes();
    if bytes.starts_with(b"MZ") && bytes.windows(expected.len()).any(|w| w == expected) {
        return Some(env!("VODKA_BUILD_ID").to_owned());
    }
    let stamp = build_stamp(&bytes).ok()?;
    Some(
        std::str::from_utf8(stamp)
            .ok()?
            .trim_end_matches(';')
            .to_owned(),
    )
}

pub(super) fn build_stamp(exe: &[u8]) -> Result<&[u8]> {
    ensure!(exe.starts_with(b"MZ"), "Not a Prosecco executable");
    let mut stamp = None;
    for (offset, _) in exe.iter().enumerate().filter(|(_, b)| **b == b'V') {
        let Some(id) = exe[offset..]
            .strip_prefix(b"VODKA-BUILD-ID:")
            .and_then(|tail| tail.get(..28))
        else {
            continue;
        };
        if id[..12].iter().all(u8::is_ascii_hexdigit)
            && id[12] == b'-'
            && id[13..27].iter().all(u8::is_ascii_digit)
            && id[27] == b';'
        {
            ensure!(
                stamp.is_none_or(|prev| prev == id),
                "Conflicting Prosecco build IDs"
            );
            stamp = Some(id);
        }
    }
    stamp.context("Missing Prosecco build ID")
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub current_version: String,
    pub latest_version: String,
    pub update_available: bool,
    pub release_name: String,
    pub release_url: String,
    pub notes: String,
    pub asset_url: Option<String>,
    pub asset_size: Option<u64>,
    pub checksums_url: Option<String>,
    /// The release host that provided the version and both file hashes.
    pub source: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProgress {
    pub stage: String,
    pub message: String,
    pub bytes: u64,
    pub total: Option<u64>,
}

fn emit_progress(
    app: &AppHandle,
    stage: &str,
    message: impl Into<String>,
    bytes: u64,
    total: Option<u64>,
) {
    let _ = app.emit(
        "update-progress",
        UpdateProgress {
            stage: stage.to_owned(),
            message: message.into(),
            bytes,
            total,
        },
    );
}
#[derive(Default)]
struct CloseGate(std::sync::Mutex<bool>);

impl CloseGate {
    fn busy(&self) -> bool {
        matches!(self.0.try_lock(), Err(std::sync::TryLockError::WouldBlock))
    }

    fn begin_close(&self) -> bool {
        match self.0.try_lock() {
            Ok(mut closing) => {
                *closing = true;
                true
            }
            Err(std::sync::TryLockError::WouldBlock) => false,
            Err(std::sync::TryLockError::Poisoned(_)) => true,
        }
    }

    fn begin_install(&self) -> Result<std::sync::MutexGuard<'_, bool>> {
        let closing = self
            .0
            .try_lock()
            .map_err(|_| anyhow!("Another update is in progress"))?;
        ensure!(!*closing, "Prosecco is closing");
        Ok(closing)
    }
}

static CLOSE_GATE: CloseGate = CloseGate(std::sync::Mutex::new(false));

pub(crate) fn begin_file_transaction() -> Result<std::sync::MutexGuard<'static, bool>> {
    CLOSE_GATE.begin_install()
}

pub fn busy() -> bool {
    CLOSE_GATE.busy()
}

pub fn begin_close() -> bool {
    CLOSE_GATE.begin_close()
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    #[serde(default)]
    body: Option<String>,
    assets: Vec<Asset>,
}
#[derive(Deserialize)]
struct Asset {
    id: u64,
    name: String,
    browser_download_url: String,
    size: u64,
    digest: Option<String>,
}

const CORE: &str = "prosecco.exe";
/// Releases of this family: v6.0.0, v6.1, v7.0.2. Everything before 6 is
/// another launcher with another layout, and never an update.
fn revision(version: &str) -> Option<(u32, u32, u32)> {
    let number = |s: &str| {
        let n = s.parse::<u32>().ok()?;
        (n.to_string() == s).then_some(n)
    };
    let mut fields = version.split('.');
    let (major, minor) = (number(fields.next()?)?, number(fields.next()?)?);
    let patch = fields.next().map_or(Some(0), number)?;
    (major >= 6 && fields.next().is_none()).then_some((major, minor, patch))
}

struct Download {
    cdn: String,
    url: String,
    size: u64,
    hash: String,
}
struct Offer {
    info: UpdateInfo,
    launcher: Download,
    core: Download,
}

fn select(releases: Vec<Release>, current: &str) -> Result<Option<Offer>> {
    let installed = revision(current).context("Invalid installed Prosecco version")?;
    let mut newer: Vec<_> = releases
        .into_iter()
        .filter(|r| !r.draft && !r.prerelease)
        .filter_map(|r| Some((revision(r.tag_name.strip_prefix('v')?)?, r)))
        .filter(|(version, _)| *version > installed)
        .collect();
    // Newest first. One that is incomplete or listed twice is passed over, so
    // a bad upload cannot keep everyone from the release before it.
    newer.sort_by_key(|(version, _)| std::cmp::Reverse(*version));
    let twice: Vec<_> = newer.windows(2).filter(|w| w[0].0 == w[1].0).map(|w| w[0].0).collect();
    Ok(newer
        .iter()
        .filter(|(version, _)| !twice.contains(version))
        .find_map(|(_, release)| offer(release, current).ok()))
}

/// What a release says about itself, short enough for one screen.
fn notes(body: Option<&str>) -> String {
    let text: String = body.unwrap_or_default().chars().filter(|c| *c == '\n' || !c.is_control()).take(4000).collect();
    let text = text.trim();
    if text.is_empty() { "The engine and the launcher, updated together.".into() } else { text.into() }
}

fn offer(r: &Release, current: &str) -> Result<Offer> {
    let target = &r.tag_name[1..];
    let root = format!("{HUB}/{REPO}/releases");
    let asset = |name: &str| -> Result<Download> {
        let mut candidates = r
            .assets
            .iter()
            .filter(|a| a.name.eq_ignore_ascii_case(name));
        let a = candidates
            .next()
            .with_context(|| format!("Missing {name}"))?;
        ensure!(
            a.name == name
                && candidates.next().is_none()
                && (1..=MAX_RELEASE_MEMBER).contains(&a.size),
            "Invalid asset {name}"
        );
        let url = format!("{root}/download/{}/{name}", r.tag_name);
        ensure!(a.browser_download_url == url, "Unexpected URL for {name}");
        let hash = gtahub::hash(a, r.body.as_deref().unwrap_or_default())?;
        ensure!(a.id != 0, "Invalid GTAHub attachment ID");
        Ok(Download {
            cdn: format!("https://lucia.st/git/{REPO}/{}/{}/{name}", r.tag_name, a.id),
            url,
            size: a.size,
            hash: hash.to_ascii_lowercase(),
        })
    };
    let launcher = asset(ASSET)?;
    let core = asset(CORE)?;
    Ok(Offer {
        info: UpdateInfo {
            current_version: current.into(),
            latest_version: target.into(),
            update_available: true,
            release_name: format!("Prosecco {target}"),
            release_url: format!("{root}/tag/{}", r.tag_name),
            notes: notes(r.body.as_deref()),
            asset_url: Some(launcher.url.clone()),
            asset_size: Some(launcher.size + core.size),
            checksums_url: None,
            source: "GTAHub".into(),
        },
        launcher,
        core,
    })
}

pub(crate) fn client(download: bool) -> Result<Client> {
    Ok(Client::builder()
        .https_only(true)
        .user_agent(concat!("Prosecco-Launcher/", env!("PROSECCO_LAUNCHER_VERSION")))
        .timeout(Duration::from_secs(if download { 180 } else { 20 }))
        .redirect(Policy::custom(move |attempt| {
            let u = attempt.url();
            if download
                && attempt.previous().len() == 1
                && u.scheme() == "https"
                && u.port().is_none()
                && u.username().is_empty()
                && u.password().is_none()
                && u.host_str() == Some("release-assets.githubusercontent.com")
            {
                attempt.follow()
            } else {
                attempt.error("Unexpected download redirect")
            }
        }))
        .build()?)
}

/// None when there is no release page to ask: not published, or taken down.
/// That is an answer, not a fault, and nobody should be told to try again.
fn listed() -> Result<Option<Vec<Release>>> {
    let mut json = Vec::new();
    let response = client(false)?
        .get(format!(
            "{HUB}/api/v1/repos/{REPO}/releases?limit=30"
        ))
        .send()?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    response
        .error_for_status()?
        .take(4 * 1024 * 1024 + 1)
        .read_to_end(&mut json)?;
    ensure!(json.len() <= 4 * 1024 * 1024, "Release list too large");
    Ok(Some(serde_json::from_slice(&json)?))
}

fn latest() -> Result<Option<Offer>> {
    select(listed()?.unwrap_or_default(), CURRENT_VERSION)
}

pub fn check() -> Result<UpdateInfo> {
    let releases = listed()?;
    ensure!(releases.is_some(), "GTAHub release page unavailable. Use From a folder if you have the download.");
    let source = "GTAHub";
    Ok(select(releases.unwrap_or_default(), CURRENT_VERSION)?.map(|o| o.info).unwrap_or_else(|| UpdateInfo {
        current_version: CURRENT_VERSION.into(),
        latest_version: CURRENT_VERSION.into(),
        update_available: false,
        release_name: format!("Prosecco {CURRENT_VERSION}"),
        release_url: format!("{HUB}/{REPO}/releases"),
        notes: String::new(),
        asset_url: None,
        asset_size: None,
        checksums_url: None,
        source: source.into(),
    }))
}

fn verified(asset: &Download, input: impl Read) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    input.take(asset.size + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 == asset.size && format!("{:x}", Sha256::digest(&bytes)) == asset.hash,
        "Prosecco size or digest mismatch"
    );
    let pe = bytes
        .get(60..64)
        .map(|s| u32::from_le_bytes(s.try_into().unwrap()) as usize)
        .context("Missing PE header")?;
    ensure!(
        bytes.get(pe..pe + 6) == Some(&b"PE\0\0\x64\x86"[..]),
        "Expected Windows x64 executable"
    );
    build_stamp(&bytes)?;
    Ok(bytes)
}

// Installed 6.0.0 reads the FIRST marker in the executable. Borrow its prefix
// from our actual stamp so no separate parser literal can precede it.
fn launcher_prefix() -> &'static str {
    let (_, marker) = std::hint::black_box(crate::BUILD_ID)
        .split_once(';').expect("paired build stamp");
    marker.split_inclusive(':').next().expect("launcher prefix")
}

fn verify_roles(launcher: &[u8], core: &[u8], target: &str) -> Result<()> {
    let stamp = build_stamp(core)?;
    ensure!(build_stamp(launcher)? == stamp, "Wrong paired build ID");
    // build_stamp includes the terminating semicolon.
    let id = std::str::from_utf8(stamp)?;
    let marker = format!("{}{target}:{target};PROSECCO-LAUNCHER-ID:{id}", launcher_prefix());
    ensure!(
        launcher
            .windows(marker.len())
            .any(|w| w == marker.as_bytes()),
        "Wrong launcher version or identity"
    );
    let prefix = launcher_prefix().as_bytes();
    ensure!(
        !core.windows(prefix.len()).any(|w| w == prefix),
        "Launcher provided as engine"
    );
    Ok(())
}

pub fn install_and_restart(
    app: &AppHandle,
    base: &Path,
    core: &Path,
    version: Option<&str>,
) -> Result<UpdateInfo> {
    own_folder(base, core)?;
    let offer = latest()?.context("No compatible release")?;
    ensure!(
        version == Some(offer.info.latest_version.as_str()),
        "Update changed. Check again."
    );
    let get = gtahub::get;
    emit_progress(
        app,
        "downloading",
        "Downloading the launcher",
        0,
        offer.info.asset_size,
    );
    let launcher = get(&offer.launcher)?;
    emit_progress(
        app,
        "downloading",
        "Downloading the engine",
        offer.launcher.size,
        offer.info.asset_size,
    );
    let engine = get(&offer.core)?;
    verify_roles(&launcher, &engine, &offer.info.latest_version)?;
    replace_pair(app, base, &launcher, &engine)?;
    Ok(offer.info)
}

fn own_folder(base: &Path, core: &Path) -> Result<()> {
    ensure!(
        std::env::current_exe()? == base.join(ASSET)
            && core == base.join(CORE)
            && swap::plain_metadata(&base.join("prosecco-portable.txt"))?.is_file(),
        "This copy of Prosecco is not in one piece. Unpack the whole folder again."
    );
    Ok(())
}

/// Identify a complete version pair. Ignore unrelated string constants, but
/// never select between conflicting launcher identities.
fn stated_version(launcher: &[u8]) -> Option<String> {
    let prefix = launcher_prefix().as_bytes();
    let mut found = None;
    for (at, _) in launcher.windows(prefix.len()).enumerate().filter(|(_, w)| *w == prefix) {
        let tail = &launcher[at + prefix.len()..];
        let Some(end) = tail.iter().take(24).position(|b| *b == b':') else { continue };
        let Ok(version) = std::str::from_utf8(&tail[..end]) else { continue };
        if revision(version).is_none() || !tail[end+1..].starts_with(format!("{version};PROSECCO-LAUNCHER-ID:").as_bytes()) {
            continue;
        }
        if found.is_some_and(|s| s != version) { return None }
        found = Some(version);
    }
    found.map(str::to_owned)
}

/// Both halves of a newer Prosecco in a folder the player unpacked, checked
/// as strictly as a download: same build, newer version, real programs.
fn from_folder(folder: &Path, current: &str) -> Result<(String, Vec<u8>, Vec<u8>)> {
    let read = |name: &str| -> Result<Vec<u8>> {
        let path = folder.join(name);
        let meta = swap::plain_metadata(&path).with_context(|| format!("There is no {name} in that folder."))?;
        ensure!(meta.is_file() && (1..=MAX_RELEASE_MEMBER).contains(&meta.len()), "{name} in that folder is not usable.");
        let bytes = std::fs::read(&path)?;
        let own = Download { cdn: String::new(), url: String::new(), size: meta.len(), hash: format!("{:x}", Sha256::digest(&bytes)) };
        verified(&own, bytes.as_slice())
    };
    let (launcher, engine) = (read(ASSET)?, read(CORE)?);
    let version = stated_version(&launcher).context("That is not Prosecco 6 or later.")?;
    ensure!(revision(&version) > revision(current), "That is version {version}. You already have {current}.");
    verify_roles(&launcher, &engine, &version)?;
    Ok((version, launcher, engine))
}

pub fn version_in(folder: &Path) -> Result<String> {
    Ok(from_folder(folder, CURRENT_VERSION)?.0)
}

pub fn install_from_folder(app: &AppHandle, base: &Path, core: &Path, folder: &Path) -> Result<String> {
    own_folder(base, core)?;
    let (version, launcher, engine) = from_folder(folder, CURRENT_VERSION)?;
    replace_pair(app, base, &launcher, &engine)?;
    Ok(version)
}

/// The pairs `pair::apply` set aside, newest first.
fn kept(base: &Path) -> Vec<std::path::PathBuf> {
    let mut found: Vec<_> = std::fs::read_dir(base)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(".prosecco-pair-"))
        .map(|e| e.path())
        .filter(|dir| [ASSET, CORE].iter().all(|name| swap::plain_metadata(&dir.join(name)).is_ok_and(|m| m.is_file())))
        .collect();
    found.sort_by_key(|dir| std::cmp::Reverse(std::fs::metadata(dir).and_then(|m| m.modified()).ok()));
    found
}

fn kept_pair(folder: &Path) -> Result<(String, Vec<u8>, Vec<u8>)> {
    let read = |name: &str| -> Result<Vec<u8>> {
        let path = folder.join(name);
        ensure!((1..=MAX_RELEASE_MEMBER).contains(&swap::plain_metadata(&path)?.len()), "The kept copy is damaged.");
        Ok(std::fs::read(path)?)
    };
    let (launcher, engine) = (read(ASSET)?, read(CORE)?);
    let version = stated_version(&launcher).context("The kept copy is damaged.")?;
    verify_roles(&launcher, &engine, &version).context("The kept copy is damaged.")?;
    Ok((version, launcher, engine))
}

/// The version from before the last update, when it is still here and whole.
pub fn kept_version(base: &Path) -> Option<String> {
    let (version, _, _) = kept_pair(kept(base).first()?).ok()?;
    (version != CURRENT_VERSION).then_some(version)
}

/// Puts that version back. This one is set aside in the same way.
pub fn go_back(app: &AppHandle, base: &Path, core: &Path) -> Result<String> {
    own_folder(base, core)?;
    let folder = kept(base).into_iter().next().context("There is no earlier version on this PC.")?;
    let (version, launcher, engine) = kept_pair(&folder)?;
    ensure!(version != CURRENT_VERSION, "There is no earlier version on this PC.");
    replace_pair(app, base, &launcher, &engine)?;
    Ok(version)
}

/// One earlier version is enough. Only folders that hold the two programs
/// and nothing else are cleared.
pub fn tidy(base: &Path) {
    for dir in kept(base).into_iter().skip(1) {
        let _ = std::fs::remove_file(dir.join(ASSET));
        let _ = std::fs::remove_file(dir.join(CORE));
        let _ = std::fs::remove_dir(dir);
    }
}

fn replace_pair(app: &AppHandle, base: &Path, launcher: &[u8], engine: &[u8]) -> Result<()> {
    let size = (launcher.len() + engine.len()) as u64;
    let transaction = begin_file_transaction()?;
    let lock = crate::instance::lock_install(base)?;
    for path in [base.join(ASSET), base.join(CORE)] {
        ensure!(
            swap::plain_metadata(&path)?.is_file()
                && installed_build_id(&path).as_deref() == Some(env!("VODKA_BUILD_ID")),
            "Installed pair changed"
        );
    }
    emit_progress(
        app,
        "installing",
        "Putting it in place",
        size,
        Some(size),
    );
    pair::apply(base, launcher, engine, |path| {
        crate::instance::restart(app, path)
    })?;
    drop(lock);
    drop(transaction);
    app.exit(0);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn fixture(version: &str, launcher: &[u8], core: &[u8]) -> Release {
        let tag = format!("v{version}");
        let asset = |name: &str, bytes: &[u8]| Asset {
            id: if name == ASSET { 1 } else { 2 },
            name: name.into(),
            size: bytes.len() as u64,
            digest: Some(format!("sha256:{:x}", Sha256::digest(bytes))),
            browser_download_url: format!("{HUB}/{REPO}/releases/download/{tag}/{name}"),
        };
        Release {
            draft: false,
            prerelease: false,
            body: None,
            assets: vec![asset(ASSET, launcher), asset(CORE, core)],
            tag_name: tag,
        }
    }

    #[test]
    #[ignore = "requires an already packaged private pair in PROSECCO_TEST_PAIR"]
    fn v711_actual_pair_from_651_and_700() {
        let folder = std::path::PathBuf::from(std::env::var_os("PROSECCO_TEST_PAIR").expect("packaged pair"));
        for previous in ["6.5.1", "7.0.0", "7.0.17"] {
            let (version, app, core) = from_folder(&folder, previous).unwrap();
            assert_eq!(version, CURRENT_VERSION);
            let mut release = fixture(&version, &app, &core);
            release.body = Some(std::fs::read_to_string(folder.join("SHA256SUMS.txt")).unwrap().trim_start_matches('\u{feff}').to_owned());
            for asset in &mut release.assets { asset.digest = None; }
            let offer = select(vec![release], previous).unwrap().unwrap();
            assert_eq!(offer.info.latest_version, version);
            assert_eq!(verified(&offer.launcher, app.as_slice()).unwrap(), app);
            assert_eq!(verified(&offer.core, core.as_slice()).unwrap(), core);
            assert!(verify_roles(&core, &app, &version).is_err());
        }
        assert!(from_folder(&folder, CURRENT_VERSION).is_err());
    }

    #[test]
    fn only_newer_releases_of_this_family_are_offered() {
        let release = |v| fixture(v, b"app", b"core");
        for other in ["5.4.2", "5.99", "6", "6.0.0.1", "6.01", "06.1", "6.1-beta", "v6.1", ""] {
            assert!(revision(other).is_none(), "{other}");
            assert!(select(vec![release(other)], "6.0.0").unwrap().is_none());
        }
        assert_eq!(revision("6.0"), revision("6.0.0"));
        let mut draft = release("6.12.0");
        draft.draft = true;
        let mut pre = release("6.11.0");
        pre.prerelease = true;
        let next = |list, now| select(list, now).unwrap().map(|o| o.info.latest_version);
        assert_eq!(next(vec![release("6.0.10"), release("6.0.9"), pre, draft], "6.0.8").unwrap(), "6.0.10");
        assert_eq!(next(vec![release("6.1"), release("7.0.0"), release("6.0.11")], "6.0.0").unwrap(), "7.0.0");
        assert_eq!(next(vec![release("6.0.0"), release("6.1.0")], "6.1.0"), None);
    }

    #[test]
    fn a_bad_newest_release_does_not_hide_the_good_one_before_it() {
        let release = |v| fixture(v, b"app", b"core");
        let mut broken = release("6.3.0");
        broken.assets.pop();
        let list = vec![release("6.2.0"), release("6.2"), broken, release("6.1.0")];
        assert_eq!(select(list, "6.0.0").unwrap().unwrap().info.latest_version, "6.1.0");
    }

    /// What the updater of the version before will look for in this program.
    #[test]
    fn this_launcher_says_its_own_version_the_way_an_update_is_checked() {
        let own = crate::BUILD_ID.as_bytes();
        assert_eq!(stated_version(own).as_deref(), Some(CURRENT_VERSION));
        assert_eq!(CURRENT_VERSION.split('.').count(), 3);
        assert!(crate::BUILD_ID.contains(&format!("PROSECCO-LAUNCHER:{CURRENT_VERSION}:{CURRENT_VERSION};PROSECCO-LAUNCHER-ID:")));
    }

    #[test]
    fn launcher65_ignores_parser_text_and_rejects_conflicting_versions() {
        let mut image = b"PROSECCO-LAUNCHER:\0PROSECCO-LAUNCHER:6.3.1:other;".to_vec();
        assert_eq!(stated_version(&image), None);
        image.extend_from_slice(&programs("6.5.0").0);
        assert_eq!(stated_version(&image).as_deref(), Some("6.5.0"));
        image.extend_from_slice(&programs("6.5.1").0);
        assert_eq!(stated_version(&image), None);
    }

    #[test]
    fn notes_come_from_the_release_and_are_kept_short() {
        assert_eq!(notes(Some("  Faster.\r\n\u{1b}Calmer. ")), "Faster.\nCalmer.");
        assert_eq!(notes(Some(&"a".repeat(9000))).len(), 4000);
        assert!(notes(None).contains("updated together"));
    }

    #[test]
    fn a_folder_is_checked_like_a_download() {
        let temp = tempfile::tempdir().unwrap();
        let (app, core) = programs("6.1.0");
        let put = |app: &[u8], core: &[u8]| {
            std::fs::write(temp.path().join(ASSET), app).unwrap();
            std::fs::write(temp.path().join(CORE), core).unwrap();
        };
        let version = |now| from_folder(temp.path(), now).map(|v| v.0).map_err(|e| e.to_string());
        assert!(version("6.0.0").unwrap_err().contains("There is no"));
        put(&app, &core);
        assert_eq!(version("6.0.0").unwrap(), "6.1.0");
        assert_eq!(version("6.1.0").unwrap_err(), "That is version 6.1.0. You already have 6.1.0.");
        put(&app, &app);
        assert!(version("6.0.0").is_err());
        let mut other = core.clone();
        let last = other.len() - 2;
        other[last] ^= 1;
        put(&app, &other);
        assert!(version("6.0.0").is_err());
        put(&programs("5.4.2").0, &core);
        assert!(version("6.0.0").unwrap_err().contains("6 or later"));
    }

    #[test]
    fn the_version_before_the_update_is_found_and_only_that_one_is_kept() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path();
        assert_eq!(kept_version(base), None);
        // Numbers no release will have: this version itself is never offered.
        for (name, version) in [("a", "999.0.1"), ("b", "999.0.2")] {
            let dir = base.join(format!(".prosecco-pair-{name}"));
            std::fs::create_dir(&dir).unwrap();
            let (app, core) = programs(version);
            std::fs::write(dir.join(ASSET), app).unwrap();
            std::fs::write(dir.join(CORE), core).unwrap();
            std::thread::sleep(Duration::from_millis(30));
        }
        assert_eq!(kept_version(base).as_deref(), Some("999.0.2"));
        tidy(base);
        assert!(!base.join(".prosecco-pair-a").exists());
        assert_eq!(kept_version(base).as_deref(), Some("999.0.2"));
        let own = programs(CURRENT_VERSION);
        std::fs::write(base.join(".prosecco-pair-b").join(ASSET), own.0).unwrap();
        assert_eq!(kept_version(base), None);
        std::fs::write(base.join(".prosecco-pair-b").join(CORE), b"MZ cut short").unwrap();
        assert_eq!(kept_version(base), None);
    }

    fn programs(version: &str) -> (Vec<u8>, Vec<u8>) {
        let mut core = vec![0u8; 64];
        core[..2].copy_from_slice(b"MZ");
        core[60] = 64;
        core.extend_from_slice(b"PE\0\0\x64\x86VODKA-BUILD-ID:0123456789ab-20260101123456;");
        let mut app = core.clone();
        app.extend_from_slice(format!("PROSECCO-LAUNCHER:{version}:{version};PROSECCO-LAUNCHER-ID:0123456789ab-20260101123456;").as_bytes());
        (app, core)
    }

    #[test]
    fn launcher47_release_and_download_contract() {
        let (app, core) = programs("6.0.1");
        let release = || fixture("6.0.1", &app, &core);
        let check = |r| select(vec![r], "6.0.0");
        let offer = check(release()).unwrap().unwrap();
        assert_eq!(offer.info.asset_size, Some((app.len() + core.len()) as u64));
        let a = verified(&offer.launcher, app.as_slice()).unwrap();
        let b = verified(&offer.core, core.as_slice()).unwrap();
        verify_roles(&a, &b, "6.0.1").unwrap();
        assert!(verify_roles(&a, &b, "6.1.0").is_err());
        assert!(verify_roles(&b, &a, "6.0.1").is_err());
        assert!(verify_roles(&a, &a, "6.0.1").is_err());
        let mut wrong = b.clone();
        let n = wrong.len();
        wrong[n - 2] ^= 1;
        assert!(verified(&offer.core, wrong.as_slice()).is_err());
        assert!(verify_roles(&a, &wrong, "6.0.1").is_err());
        let mut r = release();
        r.assets.pop();
        assert!(check(r).unwrap().is_none());
        let mut r = release();
        r.assets[1].digest = None;
        assert!(check(r).unwrap().is_none());
        let mut r = release();
        r.assets[0].browser_download_url.push_str("?other");
        assert!(check(r).unwrap().is_none());
        let mut r = release();
        r.assets.append(&mut release().assets);
        assert!(check(r).unwrap().is_none());
    }
}

fn backup_receipt(original: &Path) -> Result<String> {
    let dir = original
        .parent()
        .and_then(Path::file_name)
        .and_then(|s| s.to_str())
        .context("Missing recovery directory")?;
    let meta = swap::plain_metadata(original)?;
    ensure!(
        meta.is_file() && meta.len() <= MAX_RELEASE_MEMBER,
        "Invalid launcher backup"
    );
    let mut file = File::open(original)?;
    let mut hash = Sha256::new();
    std::io::copy(&mut file, &mut hash)?;
    Ok(format!("{dir}:{:x}", hash.finalize()))
}

pub(crate) fn acknowledge(base: &Path, receipt: &str) -> Result<()> {
    let (name, digest) = receipt.split_once(':').context("Invalid update receipt")?;
    let suffix = name
        .strip_prefix(".prosecco-launcher-update-")
        .context("Invalid recovery path")?;
    ensure!(
        suffix.len() == 12
            && suffix.bytes().all(|c| c.is_ascii_alphanumeric())
            && digest.len() == 64,
        "Invalid recovery identity"
    );
    let dir = base.join(name);
    ensure!(
        swap::plain_metadata(&dir)?.is_dir(),
        "Invalid recovery directory"
    );
    let old = dir.join(ASSET);
    ensure!(backup_receipt(&old)? == receipt, "Backup was changed");
    std::fs::remove_file(old)?;
    std::fs::remove_dir(dir)?;
    Ok(())
}
