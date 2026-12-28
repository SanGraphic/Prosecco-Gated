use super::*;

const GAME: &str = "saves/0009000000000001/game";

fn write(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn save(data: &Path, name: &str, label: &str, blob: &[u8], date: u64) {
    let dir = save_layout::container_dir(&data.join(TITLE).join(GAME), name).join("v1");
    write(&dir.join("manifest"), &save_layout::manifest(name, label, &["save"]));
    write(&dir.join("blobs"), &1u32.to_le_bytes());
    write(&dir.join("0"), blob);
    for file in ["manifest", "blobs", "0"] {
        fs::File::options().write(true).open(dir.join(file)).unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(date)).unwrap();
    }
}

fn blob(data: &Path, name: &str) -> Option<Vec<u8>> {
    fs::read(save_layout::container_dir(&data.join(TITLE).join(GAME), name).join("v1/0")).ok()
}

fn slot(name: &str) -> Slot {
    Slot { profile: "0009000000000001".into(), title: "game".into(), name: name.into() }
}

fn all(data: &Path, root: &Path) -> Found {
    look(data, vec![Place { root: root.to_owned(), depth: 24 }], &AtomicU64::new(0), |_, _| true)
}

#[test]
fn finds_saves_the_game_and_old_settings_and_touches_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mine = root.join("new/data");
    save(&mine, "SARC0000", "Auto", b"mine", 500);
    save(&mine, "SARC0001", "Slot", b"same", 300);
    let old = root.join("deep/er/Prosecco 5.4/data");
    save(&old, "SARC0000", "Older auto", b"old", 400);
    save(&old, "SARC0001", "Slot", b"same", 300);
    save(&old, "SARC0002", "  ", b"two", 100);
    write(&crate::settings::path(&old), b"[picture]\nupscaler = dlss\nmystery = 9\n");
    let game = root.join("games/The Game");
    write(&game.join(GAME_EXE), b"MZ");
    save(&game.join("inside"), "SARC0001", "never seen", b"x", 1);
    let config = serde_json::json!({"paths": {"gameDir": game, "dataDir": old}});
    write(&old.with_file_name("launcher-config.json"), config.to_string().as_bytes());
    write(&old.with_file_name("prosecco.exe"), b"");
    save(&root.join("Windows/hidden"), "SARC0001", "skipped", b"x", 1);

    let before = count(root);
    let found = all(&mine, root);
    assert_eq!(count(root), before);
    assert_eq!(found.games, [game]);
    assert_eq!(found.settings, [old.clone()]);
    let [saves] = found.saves.as_slice() else { panic!("{:?}", found.saves) };
    assert_eq!((saves.path.as_path(), saves.name.as_str(), saves.newest, saves.copy), (old.as_path(), "Prosecco 5.4", Some(400), false));
    assert_eq!(
        saves.slots.iter().map(|s| (s.beside, s.label.as_deref())).collect::<Vec<_>>(),
        [(Beside::YoursNewer, Some("Older auto")), (Beside::Same, Some("Slot")), (Beside::Empty, None)]
    );
    assert_eq!(saves.slots[0].yours.as_ref().unwrap().label.as_deref(), Some("Auto"));
    // From an empty start everything is new.
    let fresh = all(&root.join("nowhere"), &old);
    assert!(fresh.saves[0].slots.iter().all(|s| s.beside == Beside::Empty));
    // Old settings this version does not know stay behind.
    assert_eq!(adopt_settings(&old, &root.join("fresh")).unwrap(), 1);
}

fn count(root: &Path) -> usize {
    entries(root).map(|e| 1 + if e.path().is_dir() { count(&e.path()) } else { 0 }).sum()
}

#[test]
fn a_search_reports_stops_and_runs_once_at_a_time() {
    let temp = tempfile::tempdir().unwrap();
    for i in 0..40 {
        fs::create_dir_all(temp.path().join(format!("a{i}/b"))).unwrap();
    }
    save(&temp.path().join("z"), "SARC0001", "", b"x", 9);
    let data = temp.path().join("mine");
    let roots = || vec![temp.path().to_owned()];
    let found = search(&data, roots(), |_| {}).unwrap();
    assert!(!found.stopped && found.saves.len() == 1 && found.folders >= 82, "{found:?}");
    SEARCHING.store(true, Ordering::Release);
    assert!(search(&data, roots(), |_| {}).is_err());
    SEARCHING.store(false, Ordering::Release);
    let found = look(&data, vec![Place { root: temp.path().to_owned(), depth: 9 }], &AtomicU64::new(0), |_, _| false);
    assert!(found.stopped && found.folders == 1);
}

#[test]
fn an_exact_copy_is_marked_so_it_can_stay_out_of_the_way() {
    let temp = tempfile::tempdir().unwrap();
    let (mine, twin) = (temp.path().join("mine/data"), temp.path().join("twin/data"));
    for data in [&mine, &twin] {
        save(data, "SARC0001", "Slot", b"same", 300);
    }
    let found = all(&mine, temp.path());
    assert!(found.saves.len() == 1 && found.saves[0].copy);
}

#[test]
fn only_ticked_slots_come_in_and_one_restore_undoes_it() {
    let temp = tempfile::tempdir().unwrap();
    let (mine, theirs) = (temp.path().join("mine"), temp.path().join("theirs"));
    save(&mine, "SARC0000", "Auto", b"mine", 500);
    // The same slot in the old layout must not come back from under the new one.
    write(&mine.join(TITLE).join(GAME).join("SARC0001/save"), b"old layout");
    for (name, bytes) in [("SARC0000", b"theirs"), ("SARC0001", b"slot 1"), ("SARC0002", b"slot 2")] {
        save(&theirs, name, "Theirs", bytes, 700);
    }
    let shown = preview(&theirs, &mine).unwrap();
    let picked = |names: &[&str]| names.iter().map(|n| slot(n)).collect::<BTreeSet<_>>();
    assert!(bring_in(&shown, &picked(&[]), "x").is_err());
    assert!(bring_in(&shown, &picked(&["SARC0009"]), "x").is_err());
    let done = bring_in(&shown, &picked(&["SARC0001"]), "Prosecco 5.4").unwrap();
    assert_eq!(done.slots, 1);
    assert_eq!(blob(&mine, "SARC0000").unwrap(), b"mine");
    assert_eq!(blob(&mine, "SARC0001").unwrap(), b"slot 1");
    assert_eq!(blob(&mine, "SARC0002"), None);
    assert!(!mine.join(TITLE).join(GAME).join("SARC0001").exists());
    // What was shown is out of date now: look again first.
    assert!(bring_in(&shown, &picked(&["SARC0002"]), "x").is_err());
    let title = mine.join(TITLE);
    let kept = backup::list(&title).unwrap();
    assert!(kept[0].reason.contains("Prosecco 5.4"));
    backup::restore(&title, &done.backup_id.unwrap()).unwrap();
    assert_eq!(blob(&mine, "SARC0001"), None);
    assert_eq!(fs::read(title.join(GAME).join("SARC0001/save")).unwrap(), b"old layout");
    assert_eq!(blob(&theirs, "SARC0002").unwrap(), b"slot 2");
}

#[test]
fn a_first_start_takes_only_the_ticked_slots_too() {
    let temp = tempfile::tempdir().unwrap();
    let (mine, theirs) = (temp.path().join("mine"), temp.path().join("theirs"));
    save(&theirs, "SARC0001", "", b"one", 700);
    save(&theirs, "SARC0002", "", b"two", 700);
    write(&theirs.join(TITLE).join(GAME).join("notes.txt"), b"kept");
    let shown = preview(&theirs, &mine).unwrap();
    let done = bring_in(&shown, &BTreeSet::from([slot("SARC0002")]), "x").unwrap();
    assert!(done.backup_id.is_none());
    assert_eq!((blob(&mine, "SARC0001"), blob(&mine, "SARC0002").as_deref()), (None, Some(&b"two"[..])));
}

#[test]
fn a_picked_folder_works_from_inside_and_from_above() {
    let temp = tempfile::tempdir().unwrap();
    let theirs = temp.path().join("Old copy/data");
    save(&theirs, "SARC0001", "", b"one", 700);
    let mine = temp.path().join("mine");
    for folder in [temp.path().join("Old copy"), theirs.clone(), theirs.join(TITLE), theirs.join(TITLE).join("saves")] {
        let found = picked(&folder, &mine);
        assert_eq!(found.saves.len(), 1, "{}", folder.display());
        assert_eq!(found.saves[0].path, theirs);
    }
}
