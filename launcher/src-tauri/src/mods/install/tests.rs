use super::*;
use std::io::Write;

fn setup() -> (tempfile::TempDir, Config) {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("prosecco.exe"), b"MZ").unwrap();
    let mut config = Config::default();
    config.paths.larp_exe = temp.path().join("prosecco.exe");
    (temp, config)
}

fn zip(path: &Path, files: &[(&str, &str)]) -> PathBuf {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut out = zip::ZipWriter::new(fs::File::create(path).unwrap());
    for (name, text) in files {
        out.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        out.write_all(text.as_bytes()).unwrap();
    }
    out.finish().unwrap();
    path.to_owned()
}

fn put(config: &Config, path: &Path) -> Result<Installed> {
    let offer = inspect(config, path)?;
    install(config, path, &offer.sha256)
}

fn text(path: impl AsRef<Path>) -> Option<String> {
    fs::read_to_string(path).ok()
}

#[test]
fn a_mod_goes_in_switches_updates_and_comes_out_clean() {
    let (temp, config) = setup();
    let mods = temp.path().join("mods");
    let first = zip(&temp.path().join("dl/Snap Reels-1.0.zip"), &[
        ("Snap/readme.txt", "outside"), ("Snap/mods/snap.asi", "one"), ("Snap/mods/snap/ui.txt", "ui"),
        ("Snap/mods/setup.exe", "never"), ("Snap/prosecco-mod.json",
        r#"{"name":"Snap Reels","version":"1.0","author":"Someone","needs":["ViceHook"]}"#),
    ]);
    let offer = inspect(&config, &first).unwrap();
    assert!(!mods.exists());
    assert_eq!((offer.about.id.as_str(), offer.programs.as_slice(), offer.files), ("snap-reels", &["snap.asi".to_owned()][..], 3));
    assert_eq!((offer.lacks.as_slice(), offer.replaces), (&["vicehook".to_owned()][..], None));
    assert_eq!(offer.left_out, ["Snap/mods/setup.exe"]);
    install(&config, &first, &offer.sha256).unwrap();
    assert_eq!(text(mods.join("about/snap-reels/readme.txt")).as_deref(), Some("outside"));
    fs::write(mods.join("byhand.dll"), b"mine").unwrap();

    // ViceHook's own zip: the version from its name, the programs from `bin`.
    let host = zip(&temp.path().join("dl/ViceHook-0.31.0-windows-x64.zip"), &[("install.bat", "x"), ("bin/ViceHook.dll", "host")]);
    let entry = put(&config, &host).unwrap();
    assert_eq!((entry.about.id.as_str(), entry.about.version.as_str()), ("vicehook", "0.31.0"));
    let all = overview(&config).unwrap();
    assert!(all.iter().all(|m| m.enabled && m.missing == 0 && m.lacks.is_empty()));
    assert_eq!((all[0].needed_by.len(), all[1].needed_by.as_slice()), (0, &["Snap Reels".to_owned()][..]));

    switch(&config, "snap-reels", false).unwrap();
    assert!(!mods.join("snap.asi").exists() && mods.join("snap.asi.disabled").is_file());
    assert!(!overview(&config).unwrap()[0].enabled);

    let second = zip(&temp.path().join("dl/next.zip"), &[("snap.asi", "two"), ("prosecco-mod.json", r#"{"name":"Snap Reels","version":"1.1"}"#)]);
    assert_eq!(inspect(&config, &second).unwrap().replaces.as_deref(), Some("1.0"));
    put(&config, &second).unwrap();
    // It was off, so the new version is off too.
    assert!(!mods.join("snap.asi").exists());
    switch(&config, "snap-reels", true).unwrap();
    assert_eq!(text(mods.join("snap.asi")).as_deref(), Some("two"));
    assert!(!mods.join("snap/ui.txt").exists());
    assert_eq!(text(temp.path().join("removed-mods/snap-reels/snap/ui.txt")).as_deref(), Some("ui"));

    let kept = remove(&config, "snap-reels").unwrap();
    assert_eq!(text(kept.join("snap.asi")).as_deref(), Some("two"));
    assert!(!mods.join("snap.asi").exists() && mods.join("byhand.dll").exists() && mods.join("ViceHook.dll").exists());
    assert_eq!(overview(&config).unwrap().len(), 1);
    assert!(remove(&config, "snap-reels").is_err());
}

#[test]
fn a_zip_that_reaches_out_or_takes_what_is_not_its_own_is_refused() {
    let (temp, config) = setup();
    let mods = temp.path().join("mods");
    let tries: [(&[(&str, &str)], &str); 5] = [
        (&[("../evil.dll", "x"), ("a.dll", "x")], "unsafe name"),
        (&[("C:/evil.dll", "x")], "unsafe name"),
        (&[("notes.txt", "x")], "no mod"),
        (&[("d3d12core.dll", "x")], "belongs to"),
        (&[("a.asi", "x"), ("A.ASI", "x")], "twice"),
    ];
    for (i, (files, says)) in tries.iter().enumerate() {
        let path = zip(&temp.path().join(format!("dl/{i}.zip")), files);
        let error = format!("{:#}", inspect(&config, &path).unwrap_err());
        assert!(error.contains(says), "{error}");
    }
    fs::write(temp.path().join("dl/not.zip"), b"hello").unwrap();
    assert!(inspect(&config, &temp.path().join("dl/not.zip")).is_err());
    assert!(!mods.exists());

    fs::create_dir(&mods).unwrap();
    fs::write(mods.join("x.asi.disabled"), b"by hand").unwrap();
    let one = zip(&temp.path().join("dl/one.zip"), &[("x.asi", "x")]);
    assert!(inspect(&config, &one).unwrap_err().to_string().contains("by hand"));
    fs::remove_file(mods.join("x.asi.disabled")).unwrap();
    let shown = inspect(&config, &one).unwrap().sha256;
    put(&config, &one).unwrap();
    let two = zip(&temp.path().join("dl/two.zip"), &[("X.asi", "x")]);
    assert!(inspect(&config, &two).unwrap_err().to_string().contains("one already uses"));
    zip(&one, &[("x.asi", "swapped")]);
    assert!(install(&config, &one, &shown).unwrap_err().to_string().contains("changed"));
    assert_eq!(text(mods.join("x.asi")).as_deref(), Some("x"));
}

#[test]
fn a_failed_install_leaves_the_old_version_working() {
    let (temp, config) = setup();
    let mods = temp.path().join("mods");
    put(&config, &zip(&temp.path().join("dl/a-1.0.zip"), &[("a.asi", "one")])).unwrap();
    // A folder where the new version wants a file.
    fs::create_dir(mods.join("b.txt")).unwrap();
    let next = zip(&temp.path().join("dl/a-2.0.zip"), &[("a.asi", "two"), ("b.txt", "x")]);
    assert!(put(&config, &next).is_err());
    assert_eq!(text(mods.join("a.asi")).as_deref(), Some("one"));
    assert_eq!(overview(&config).unwrap()[0].entry.about.version, "1.0");
}

fn none(_: &Known) -> Result<tempfile::TempPath> {
    bail!("no network here")
}

#[test]
fn a_listed_mod_brings_what_it_needs_and_a_stranger_file_is_refused() {
    let (temp, config) = setup();
    let folder = temp.path().join(WAITING);
    zip(&folder.join("a-reels.zip"), &[("reels.asi", "x"), ("prosecco-mod.json", r#"{"name":"Reels","what":"Video on the phone.","needs":["vicehook"]}"#)]);
    zip(&folder.join("broken.zip"), &[("readme.txt", "x")]);
    let look = shelf(&config).unwrap();
    assert_eq!(look.mods.iter().map(|m| m.about.name.as_str()).collect::<Vec<_>>(), ["Reels", "ViceHook"]);
    assert_eq!((look.mods[0].brings.as_slice(), &look.mods[0].state, look.mods[0].page), (&["ViceHook".to_owned()][..], &State::New, None));
    assert_eq!((look.mods[1].page, look.problems.len()), (Some("https://vicehook.com/"), 1));
    assert!(!temp.path().join("mods").exists());

    let error = format!("{:#}", add(&config, "reels", &none).unwrap_err());
    assert!(error.contains("Reels needs vicehook") && error.contains("no network"), "{error}");
    // Something else at that address is not installed.
    let other = |_: &Known| {
        let file = tempfile::NamedTempFile::new()?.into_temp_path();
        zip(&file, &[("bin/ViceHook.dll", "not theirs")]);
        Ok(file)
    };
    assert!(format!("{:#}", add(&config, "reels", &other).unwrap_err()).contains("not the file its author released"));
    assert!(overview(&config).unwrap().is_empty());
    assert!(add(&config, "nothing", &none).is_err());

    // A zip on this PC comes before the author's page.
    zip(&folder.join("vicehook.zip"), &[("ViceHook.dll", "x")]);
    assert_eq!(add(&config, "reels", &none).unwrap(), ["vicehook", "Reels"]);
    assert!(shelf(&config).unwrap().mods.iter().all(|m| m.state == State::Installed && m.brings.is_empty()));
    fs::remove_file(folder.join("vicehook.zip")).unwrap();
    assert_eq!(shelf(&config).unwrap().mods[1].state, State::Update);
}

#[test]
fn zips_install_themselves_only_once() {
    let (temp, config) = setup();
    assert!(automatic(&config, &none).unwrap().installed.is_empty());
    let folder = temp.path().join(WAITING);
    zip(&folder.join("a-reels.zip"), &[("reels.asi", "x"), ("prosecco-mod.json", r#"{"name":"Reels","needs":["vicehook"]}"#)]);
    zip(&folder.join("vicehook.zip"), &[("ViceHook.dll", "x")]);
    assert_eq!(automatic(&config, &none).unwrap().installed, ["vicehook", "Reels"]);
    // Taking one out is a decision. It does not come back by itself.
    remove(&config, "reels").unwrap();
    let again = automatic(&config, &none).unwrap();
    assert!(again.installed.is_empty() && again.problems.is_empty() && again.mods[1].state == State::New);
    // Its next version is news again.
    zip(&folder.join("a-reels.zip"), &[("reels.asi", "y"), ("prosecco-mod.json", r#"{"name":"Reels","version":"2"}"#)]);
    assert_eq!(automatic(&config, &none).unwrap().installed, ["Reels"]);
    // Two that need each other end in a message, not in a loop.
    zip(&folder.join("one.zip"), &[("one.asi", "x"), ("prosecco-mod.json", r#"{"name":"One","needs":["two"]}"#)]);
    zip(&folder.join("two.zip"), &[("two.asi", "x"), ("prosecco-mod.json", r#"{"name":"Two","needs":["one"]}"#)]);
    let circle = automatic(&config, &none).unwrap();
    assert!(circle.installed.is_empty() && circle.problems[0].contains("circle"), "{:?}", circle.problems);
}

#[test]
fn a_crash_points_at_the_mod_it_happened_in_or_the_new_ones() {
    let (temp, config) = setup();
    let names = |module| suspects(&config, module).unwrap().into_iter().map(|s| (s.name, s.sure)).collect::<Vec<_>>();
    assert!(names(Some("reels.asi")).is_empty());
    put(&config, &zip(&temp.path().join("dl/garage-1.0.zip"), &[("garage.asi", "x")])).unwrap();
    drove_well(&config).unwrap();
    put(&config, &zip(&temp.path().join("dl/reels-1.0.zip"), &[("reels.asi", "x")])).unwrap();
    fs::write(temp.path().join("mods/byhand.asi"), b"x").unwrap();
    assert_eq!(names(Some("GARAGE.asi")), [("garage".to_owned(), true)]);
    assert_eq!(names(Some("byhand.asi")), [("byhand.asi".to_owned(), true)]);
    assert_eq!(names(Some("ntdll.dll")), [("reels".to_owned(), false)]);
    assert_eq!(names(None), [("reels".to_owned(), false)]);
    switch(&config, "reels", false).unwrap();
    assert!(names(None).is_empty());
}
