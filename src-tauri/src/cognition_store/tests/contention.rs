use super::*;
use crate::state::lease;
use std::sync::Barrier;

fn staged(dir: &Path) -> PathBuf {
    dir.join(interrupted::temporary_name(uuid::Uuid::new_v4()))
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
fn first_publication_preserves_a_file_created_after_the_absence_check() {
    let dir = TestDir::new();
    let path = dir.path().join(COGNITION_FILE);
    let _writer = lease::exclusive(dir.path()).unwrap();
    assert!(current_snapshot(dir.path(), "project-a").unwrap().is_none());
    fs::write(&path, b"{incomplete").unwrap();
    let result = publish_snapshot(dir.path(), "project-a", &snapshot("project-a", "new"), publish_new_file);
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
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outside.path(), &link).unwrap();
        std::os::unix::fs::symlink(&protected, staged(dir.path())).unwrap();
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let status = std::process::Command::new("powershell.exe")
            .creation_flags(0x0800_0000)
            .env("KVBA_LINK", &link)
            .env("KVBA_DEST", outside.path())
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
    assert_eq!(cleanup_interrupted_writes(dir.path()).unwrap(), 0);
    assert!(cleanup_interrupted_writes(&link).is_err());
    assert!(fs::symlink_metadata(link).is_ok());
    assert_eq!(fs::read(protected).unwrap(), b"outside");
}
