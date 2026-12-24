use super::*;
use crate::state::lease;
use std::sync::Barrier;

fn staged(dir: &Path) -> PathBuf {
    dir.join(interrupted::temporary_name(uuid::Uuid::new_v4()))
}

fn link_directory(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let status = std::process::Command::new("powershell.exe")
            .creation_flags(0x0800_0000)
            .env("KVBA_LINK", link)
            .env("KVBA_DEST", target)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "New-Item -ItemType Junction -Path $env:KVBA_LINK -Target $env:KVBA_DEST -ErrorAction Stop | Out-Null",
            ])
            .status()
            .unwrap();
        assert!(status.success());
    }
}

#[test]
fn a_held_lease_blocks_writes_recovery_and_cleanup_only_in_its_project() {
    let dir = TestDir::new();
    let path = dir.path().join(COGNITION_FILE);
    let legacy = legacy_json();
    fs::write(&path, &legacy).unwrap();
    let writer = lease::exclusive(dir.path()).unwrap();
    let temp = staged(dir.path());
    fs::write(&temp, b"active write").unwrap();
    let new = snapshot("project-a", "new");
    assert!(load(dir.path(), "project-a").unwrap().unwrap().project.migrated);
    for err in [
        restore(dir.path(), "project-a").unwrap_err(),
        save(dir.path(), "project-a", &new).unwrap_err(),
        save_if_current(dir.path(), "project-a", &new, None).unwrap_err(),
    ] {
        assert!(matches!(err, CognitionStoreError::Io { operation: "lock writer for", .. }));
    }
    assert_eq!(fs::read(&temp).unwrap(), b"active write");
    assert_eq!(fs::read(&path).unwrap(), legacy);
    assert_eq!(dir.data_files(), 2);
    let other = TestDir::new();
    save(other.path(), "project-b", &snapshot("project-b", "other")).unwrap();
    drop(writer);
    assert!(restore(dir.path(), "project-a").unwrap().unwrap().project.migrated);
    assert!(!temp.exists());
    assert_eq!(fs::read(dir.path().join(format!("cognition.v1-{}.json", short_id(&legacy, 16)))).unwrap(), legacy);
}

#[test]
fn standalone_writes_take_the_application_lease_before_creating_a_project() {
    let root = TestDir::new();
    let key = "abc0123456789def";
    let dir = root.path().join("projects").join(key);
    let first = snapshot(key, "first");
    let second = snapshot(key, "second");
    let profile = lease::exclusive(root.path()).unwrap();
    for err in [save(&dir, key, &first).unwrap_err(), save_if_current(&dir, key, &first, None).unwrap_err()] {
        assert!(matches!(err, CognitionStoreError::Io { source, .. } if source.kind() == io::ErrorKind::WouldBlock));
    }
    assert!(!dir.parent().unwrap().exists());
    save_under_lease(&dir, key, &first, None).unwrap();
    assert!(save(&dir, key, &second).is_err());
    assert!(save_if_current(&dir, key, &second, Some(&first.snapshot_id)).is_err());
    assert_eq!(load(&dir, key).unwrap().unwrap(), first);
    drop(profile);
    save_if_current(&dir, key, &second, Some(&first.snapshot_id)).unwrap();
    assert_eq!(load(&dir, key).unwrap().unwrap(), second);
}

#[test]
fn missing_parent_traversals_cannot_hide_a_first_or_existing_profile_write() {
    let root = TestDir::new();
    let key = "abc0123456789def";
    let projects = root.path().join("projects");
    let dir = projects.join(key);
    let alias = projects.join("absent").join("..").join(key);
    let nested = projects.join("absent").join("child").join("..").join("..").join(key);
    let first = snapshot(key, "first");
    let next = snapshot(key, "next");
    let profile = lease::exclusive(root.path()).unwrap();
    for path in [&alias, &nested] {
        assert!(save_if_current(path, key, &first, None).is_err());
        assert!(save(path, key, &first).is_err());
    }
    assert!(!projects.exists());
    save_under_lease(&dir, key, &first, None).unwrap();
    for path in [&alias, &nested] {
        assert!(save(path, key, &next).is_err());
        assert!(save_if_current(path, key, &next, Some(&first.snapshot_id)).is_err());
    }
    assert!(!projects.join("absent").exists());
    assert_eq!(load(&dir, key).unwrap().unwrap(), first);
    // A real parent followed by ".." is a resolvable alias. It takes the
    // same lock and can publish normally once the owner has exited.
    fs::create_dir(projects.join("absent")).unwrap();
    assert!(save(&alias, key, &next).is_err());
    drop(profile);
    let path = save_if_current(&alias, key, &next, Some(&first.snapshot_id)).unwrap();
    assert_eq!(path, alias.join(COGNITION_FILE));
    assert_eq!(load(&dir, key).unwrap().unwrap(), next);
}

#[test]
fn a_profile_alias_resolves_to_the_same_writer_before_and_after_first_launch() {
    let (root, aliases) = (TestDir::new(), TestDir::new());
    let link = aliases.path().join("alias");
    link_directory(root.path(), &link);
    let key = "abc0123456789def";
    let alias = link.join("projects").join(key);
    let real = root.path().join("projects").join(key);
    let first = snapshot(key, "first");
    let next = snapshot(key, "next");
    let profile = lease::exclusive(root.path()).unwrap();
    for err in [save(&alias, key, &first).unwrap_err(), save_if_current(&alias, key, &first, None).unwrap_err()] {
        assert!(matches!(err, CognitionStoreError::Io { source, .. } if source.kind() == io::ErrorKind::WouldBlock));
    }
    assert!(!real.parent().unwrap().exists());
    save_under_lease(&real, key, &first, None).unwrap();
    assert!(save(&alias, key, &next).is_err());
    assert!(save_if_current(&alias, key, &next, Some(&first.snapshot_id)).is_err());
    assert_eq!(load(&real, key).unwrap().unwrap(), first);
    drop(profile);
    assert_eq!(save_if_current(&alias, key, &next, Some(&first.snapshot_id)).unwrap(), alias.join(COGNITION_FILE));
    assert_eq!(load(&real, key).unwrap().unwrap(), next);
}

#[test]
fn exactly_one_writer_can_commit_from_each_base_including_a_missing_snapshot() {
    let root = TestDir::new();
    let dir = root.path().join("first-launch");
    assert!(restore(&dir, "project-a").unwrap().is_none());
    assert!(save_if_current(&dir, "project-a", &snapshot("project-a", "stale"), Some("lost")).is_err());
    assert!(!dir.exists());
    let mut base = None;
    for round in 0..3 {
        let gate = Barrier::new(8);
        let expected = base.as_deref();
        let winners = std::thread::scope(|scope| {
            let writers = (0..8)
                .map(|n| {
                    let candidate = snapshot("project-a", &format!("{round}-{n}"));
                    let (gate, dir) = (&gate, &dir);
                    scope.spawn(move || {
                        gate.wait();
                        save_if_current(dir, "project-a", &candidate, expected).ok().map(|_| candidate)
                    })
                })
                .collect_vec();
            writers.into_iter().filter_map(|writer| writer.join().unwrap()).collect_vec()
        });
        assert_eq!(winners.len(), 1);
        let stored = load(&dir, "project-a").unwrap().unwrap();
        assert_eq!(stored, winners[0]);
        base = Some(stored.snapshot_id);
    }
}

#[test]
fn shared_files_cannot_supply_snapshots_or_verified_backups() {
    let dir = TestDir::new();
    let s = snapshot("project-a", "seed");
    let original = dir.path().join("outside.json");
    let bytes = serde_json::to_vec(&s).unwrap();
    fs::write(&original, &bytes).unwrap();
    let target = dir.path().join(COGNITION_FILE);
    fs::hard_link(&original, &target).unwrap();
    assert!(load(dir.path(), "project-a").is_err());
    assert!(save_if_current(dir.path(), "project-a", &snapshot("project-a", "next"), Some(&s.snapshot_id)).is_err());
    assert!(backup_checked(&target, &bytes).is_err());
    assert_eq!(fs::read(&original).unwrap(), bytes);
    assert_eq!(fs::read(&target).unwrap(), bytes);
}

#[cfg(unix)]
#[test]
fn a_standalone_writer_finishes_only_its_interrupted_first_publication() {
    use std::os::unix::fs::MetadataExt;
    let dir = TestDir::new();
    let path = dir.path();
    let key = "project-a";
    let first = snapshot(key, "first");
    let next = snapshot(key, "next");
    let bytes = serde_json::to_vec(&first).unwrap();
    let (temp, unrelated) = (staged(path), staged(path));
    let target = path.join(COGNITION_FILE);
    fs::write(&temp, &bytes).unwrap();
    fs::write(&unrelated, &bytes).unwrap();
    // Kill point inside publish_new_file: the destination exists but the
    // original staging name hasn't been removed yet.
    fs::hard_link(&temp, &target).unwrap();
    let writer = lease::exclusive(path).unwrap();
    assert!(load(path, key).is_err());
    assert!(save(path, key, &next).is_err());
    assert!(save_if_current(path, key, &next, Some(&first.snapshot_id)).is_err());
    assert_eq!(fs::metadata(&temp).unwrap().nlink(), 2);
    drop(writer);
    // Recovery is not permission for a stale first writer to replace it.
    assert!(save_if_current(path, key, &next, None).is_err());
    assert!(!temp.exists());
    assert_eq!(fs::metadata(&target).unwrap().nlink(), 1);
    assert_eq!(fs::read(&target).unwrap(), bytes);
    assert_eq!(load(path, key).unwrap().unwrap(), first);
    save_if_current(path, key, &next, Some(&first.snapshot_id)).unwrap();
    assert_eq!(load(path, key).unwrap().unwrap(), next);
    assert_eq!(fs::read(&unrelated).unwrap(), bytes);
}

#[cfg(unix)]
#[test]
fn interrupted_publication_requires_an_exclusive_pair_a_reserved_name_and_a_valid_owner() {
    for case in ["third-link", "symlink", "bad-name", "malformed", "wrong-owner"] {
        let (dir, outside) = (TestDir::new(), TestDir::new());
        let key = "project-a";
        let owner = if case == "wrong-owner" { "project-b" } else { key };
        let target = dir.path().join(COGNITION_FILE);
        let temp = if case == "bad-name" { dir.path().join(".kvba.00000000000040000000000000000000.tmp") } else { staged(dir.path()) };
        let other = outside.path().join("unrelated");
        let bytes = if case == "malformed" { b"{".to_vec() } else { serde_json::to_vec(&snapshot(owner, "first")).unwrap() };
        fs::write(&target, &bytes).unwrap();
        if case == "symlink" {
            std::os::unix::fs::symlink(&target, &temp).unwrap();
        } else {
            fs::hard_link(&target, &temp).unwrap();
        }
        if matches!(case, "third-link" | "symlink") {
            fs::hard_link(&target, &other).unwrap();
        }
        assert!(save(dir.path(), key, &snapshot(key, "next")).is_err(), "{case}");
        assert_eq!(fs::read(&target).unwrap(), bytes, "{case}");
        assert_eq!(fs::read(&temp).unwrap(), bytes, "{case}");
        if matches!(case, "third-link" | "symlink") {
            assert_eq!(fs::read(&other).unwrap(), bytes, "{case}");
        }
    }
}

#[test]
fn reusing_an_id_requires_an_unchanged_snapshot() {
    let dir = TestDir::new();
    let mut s = snapshot("project-a", "base");
    let path = save_if_current(dir.path(), "project-a", &s, None).unwrap();
    let bytes = fs::read(&path).unwrap();
    save_if_current(dir.path(), "project-a", &s, Some(&s.snapshot_id)).unwrap();
    s.work_units[0].goal = "different".into();
    assert!(save_if_current(dir.path(), "project-a", &s, Some(&s.snapshot_id)).is_err());
    assert!(save(dir.path(), "project-a", &s).is_err());
    assert_eq!(fs::read(path).unwrap(), bytes);
}

#[test]
fn a_project_moved_after_validation_cannot_publish_to_its_replacement() {
    let root = TestDir::new();
    let path = root.path().join("ledger");
    let archived = root.path().join("archived");
    let key = "project-a";
    let original = snapshot(key, "old");
    let replacement = snapshot(key, "other");
    save(&path, key, &original).unwrap();
    let writer = project_writer(&path).unwrap();
    let base = current_snapshot(&path, key, &writer).unwrap();
    let moved = fs::rename(&path, &archived);
    #[cfg(windows)]
    if let Err(error) = &moved {
        assert!(matches!(error.raw_os_error(), Some(5 | 32)));
        assert!(save(&path, key, &replacement).is_err());
        return;
    }
    moved.unwrap();
    save(&path, key, &replacement).unwrap();
    assert!(commit(&path, key, &snapshot(key, "late"), base, &writer).is_err());
    assert_eq!(load(&path, key).unwrap().unwrap(), replacement);
    assert_eq!(load(&archived, key).unwrap().unwrap(), original);
}

#[test]
fn first_publication_preserves_a_file_created_after_the_absence_check() {
    let dir = TestDir::new();
    let path = dir.path().join(COGNITION_FILE);
    let writer = lease::exclusive(dir.path()).unwrap();
    assert!(current_snapshot(dir.path(), "project-a", &writer).unwrap().is_none());
    fs::write(&path, b"{incomplete").unwrap();
    let result = publish_snapshot(dir.path(), "project-a", &snapshot("project-a", "new"), &writer, publish_new_file);
    assert!(matches!(result, Err(CognitionStoreError::Io { source, .. }) if source.kind() == io::ErrorKind::AlreadyExists));
    assert_eq!(fs::read(path).unwrap(), b"{incomplete");
    assert_eq!(dir.data_files(), 1);
}

#[test]
fn a_backup_that_appears_during_staging_is_never_overwritten() {
    let dir = TestDir::new();
    let backup = dir.path().join("settings.invalid-1234567890abcdef.json");
    let result = write_atomic_using(&backup, b"staged", |temp, target| {
        fs::write(target, b"already there")?;
        publish_new_file(temp, target)
    });
    assert!(matches!(result, Err(CognitionStoreError::Io { source, .. }) if source.kind() == io::ErrorKind::AlreadyExists));
    assert!(backup_checked(&backup, b"staged").is_err());
    backup_checked(&backup, b"already there").unwrap();
    assert_eq!(fs::read(backup).unwrap(), b"already there");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn cleanup_only_unlinks_reserved_regular_names_without_promoting_uncommitted_bytes() {
    let dir = TestDir::new();
    let _writer = lease::exclusive(dir.path()).unwrap();
    let original = dir.path().join(COGNITION_FILE);
    fs::write(&original, b"{broken").unwrap();
    let nested = staged(dir.path());
    fs::create_dir(&nested).unwrap();
    let protected = [
        staged(&nested),
        dir.path().join("user.tmp"),
        dir.path().join(".kvba.123.tmp"),
        dir.path().join(".kvba.0123456789abcdef0123456789abcdef.tmp"),
        dir.path().join(".kvba.00000000000040000000000000000000.tmp"),
        dir.path().join(".kvba.0123456789AB4DEF8123456789ABCDEF.tmp"),
        dir.path().join(".kvba-0123456789ab4def8123456789abcdef.tmp"),
        dir.path().join("history.invalid-0123456789abcdef.json"),
    ];
    for file in &protected {
        fs::write(file, b"untouched").unwrap();
    }
    let (partial, synced) = (staged(dir.path()), staged(dir.path()));
    fs::write(&partial, b"{").unwrap();
    fs::write(&synced, legacy_json()).unwrap();
    assert_eq!(cleanup_interrupted_writes(dir.path()).unwrap(), 2);
    assert_eq!(cleanup_interrupted_writes(dir.path()).unwrap(), 0);
    assert!(!partial.exists() && !synced.exists());
    assert_eq!(fs::read(original).unwrap(), b"{broken");
    for file in &protected {
        assert_eq!(fs::read(file).unwrap(), b"untouched");
    }
}

#[test]
fn cleanup_does_not_follow_a_linked_directory_or_a_linked_candidate() {
    let (dir, outside) = (TestDir::new(), TestDir::new());
    let _writer = lease::exclusive(dir.path()).unwrap();
    let (link, protected) = (staged(dir.path()), staged(outside.path()));
    fs::write(&protected, b"outside").unwrap();
    link_directory(outside.path(), &link);
    #[cfg(unix)]
    std::os::unix::fs::symlink(&protected, staged(dir.path())).unwrap();
    assert_eq!(cleanup_interrupted_writes(dir.path()).unwrap(), 0);
    assert!(cleanup_interrupted_writes(&link).is_err());
    assert!(fs::symlink_metadata(link).is_ok());
    assert_eq!(fs::read(protected).unwrap(), b"outside");
}
