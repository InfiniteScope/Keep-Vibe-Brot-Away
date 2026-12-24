//! Use synthetic project data only. No listener, account or real Vault.
use super::*;
use crate::state::lease;

#[test]
fn project_jobs_hold_the_lease_but_idle_routes_do_not() {
    let data = tempfile::tempdir().unwrap();
    let service = Arc::new(Briefings::with_lease(Arc::new(lease::exclusive(data.path()).unwrap())));
    let other = Arc::downgrade(&service);
    let route = rss::router(&service);
    let worker = service.project(KEY, lease::project_directory(data.path(), KEY).unwrap()).unwrap();
    drop(service);
    assert!(other.upgrade().is_none());
    assert_eq!(lease::exclusive(data.path()).unwrap_err().kind(), io::ErrorKind::WouldBlock);
    drop(worker);
    let _next = lease::exclusive(data.path()).unwrap();
    drop(route);
}

#[test]
fn a_leased_project_rejects_directory_links_added_after_the_preview() {
    for parent in [false, true] {
        let data = tempfile::tempdir().unwrap();
        let directory = lease::project_directory(data.path(), KEY).unwrap();
        cognition_store::save(&directory, KEY, &snap(vec![unit(1, "login.rs")])).unwrap();
        let service = Briefings::with_lease(Arc::new(lease::exclusive(data.path()).unwrap()));
        let p = service.project(KEY, directory.clone()).unwrap();
        p.refresh().unwrap();
        let token = p.preview(Proposal::Rss).unwrap()["token"].as_str().unwrap().into();
        // Leave byte-for-byte identical data behind the link. A content
        // comparison on its own cannot tell that the destination changed.
        let link = if parent { data.path().join("projects") } else { directory };
        let target = data.path().join("other");
        fs::rename(&link, &target).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &link).unwrap();
        #[cfg(windows)]
        if std::os::windows::fs::symlink_dir(&target, &link).is_err() {
            assert!(quiet("cmd").into_std().args(["/D", "/C", "mklink", "/J"]).arg(&link).arg(&target).output().unwrap().status.success());
        }
        let book = if parent { target.join(KEY) } else { target }.join(STORE);
        let original = fs::read(&book).unwrap();
        assert!(p.read_disk().is_err());
        assert!(p.apply(Action::Confirm { token }).is_err());
        assert!(p.view().is_none());
        assert!(p.refresh().is_err());
        assert_eq!(fs::read(&book).unwrap(), original);
    }
}

#[test]
fn dropping_the_service_cancels_its_listener_task() {
    let service = Arc::new(Briefings::default());
    let router = rss::router(&service);
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    *service.listener.lock() = Some(spawn(async move {
        let _keep = (tx, router);
        std::future::pending::<()>().await;
    }));
    drop(service);
    let result = rx.recv_timeout(std::time::Duration::from_secs(5));
    assert_eq!(result, Err(std::sync::mpsc::RecvTimeoutError::Disconnected));
}

#[test]
fn independent_profiles_do_not_overwrite_the_same_vault_revision() {
    let vault = tempfile::tempdir().unwrap();
    let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let snapshot = snap(vec![unit(1, "login.rs")]);
    let profile = |dir: &tempfile::TempDir, alias: &str| {
        let p = project_for(&Briefings::default(), dir, &snapshot);
        confirm(&p, Proposal::Preferences { preferences: Preferences { alias: alias.into(), ..Default::default() } });
        bind_vault(&p, vault.path());
        p
    };
    let a = profile(&one, "第一份");
    let b = profile(&two, "第二份");
    let start = std::sync::Barrier::new(2);
    let send = |p: &Project| {
        start.wait();
        p.export()
    };
    let (left, right) = std::thread::scope(|scope| {
        let left = scope.spawn(|| send(&a));
        let right = send(&b);
        (left.join().unwrap(), right)
    });
    let (winner, loser) = match (left, right) {
        (Ok(()), Err(e)) if e.contains("同名") => (&a, &b),
        (Err(e), Ok(())) if e.contains("同名") => (&b, &a),
        result => panic!("expected one no-clobber conflict, got {result:?}"),
    };
    let book = winner.view().unwrap();
    let (target, item) = (&book.vault.as_ref().unwrap().target, &book.items[0]);
    let path = target.directory(KEY, item).join(vault::filename(item, 1));
    let text = vault::markdown(&book.preferences.alias, item, None);
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
    assert_eq!(book.unwritten(&target.id()).count(), 0);
    assert_eq!(loser.view().unwrap().unwritten(&target.id()).count(), 1);
    assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
}

#[test]
fn a_note_linked_before_the_local_receipt_survives_restart() {
    let data = tempfile::tempdir().unwrap();
    let vault = tempfile::tempdir().unwrap();
    let p = project_for(&Briefings::default(), &data, &snap(vec![unit(1, "login.rs")]));
    bind_vault(&p, vault.path());
    let book = p.view().unwrap();
    let (target, item) = (&book.vault.as_ref().unwrap().target, &book.items[0]);
    let path = target.directory(KEY, item).join(vault::filename(item, 1));
    let text = vault::markdown(&book.preferences.alias, item, None);
    // Simulate a stop between the no-clobber link and saving the receipt.
    let staged = vault::Staged::write(target, KEY, item, &text).unwrap();
    assert!(!path.exists());
    staged.commit().unwrap();
    drop(staged);
    let edited = format!("{text}\n手工批注");
    fs::write(&path, &edited).unwrap();
    let restarted = Project::new(KEY.into(), p.directory.clone());
    restarted.refresh().unwrap();
    assert!(restarted.export().unwrap_err().contains("同名"));
    assert_eq!(restarted.view().unwrap().unwritten(&target.id()).count(), 1);
    assert_eq!(fs::read_to_string(&path).unwrap(), edited);
    assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
}

#[test]
fn a_hard_link_cannot_transfer_a_briefing_grant_between_profiles_with_the_same_key() {
    let (one, two, vault) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let snapshot = snap(vec![unit(1, "login.rs")]);
    let a = project_for(&Briefings::default(), &one, &snapshot);
    let b = project_for(&Briefings::default(), &two, &snapshot);
    bind_vault(&a, vault.path());
    let (source, alias) = (a.directory.join(STORE), b.directory.join(STORE));
    let original = fs::read(&source).unwrap();
    fs::remove_file(&alias).unwrap();
    fs::hard_link(&source, &alias).unwrap();
    assert!(b.refresh().is_err() && b.view().is_none());
    assert!(a.export().is_err() && a.view().is_none());
    assert_eq!(fs::read(&source).unwrap(), original);
    assert_eq!(fs::read(&alias).unwrap(), original);
    assert!(!vault.path().join("KVBA").exists());
    fs::remove_file(alias).unwrap();
    a.refresh().unwrap();
    a.export().unwrap();
}

// Leave only the on-disk state a killed process would have left. No live
// handles are leaked, and all directory enumeration here is fixture-only.
fn interrupted_export(project: &Project, linked: bool) -> (PathBuf, PathBuf) {
    let book = project.checked_view().unwrap();
    let (target, item) = (&book.vault.as_ref().unwrap().target, &book.items[0]);
    let path = target.directory(KEY, item).join(vault::filename(item, item.revision));
    let text = vault::markdown(&book.preferences.alias, item, None);
    let mut staged = vault::Staged::write(target, KEY, item, &text).unwrap();
    let mut next = (*book).clone();
    next.vault_attempt = Some(staged.intent(project, &book, item).unwrap());
    project.save(next).unwrap();
    if linked {
        staged.commit().unwrap();
    }
    staged.cleanup = false;
    drop(staged);
    let temporary =
        fs::read_dir(path.parent().unwrap()).unwrap().map(|entry| entry.unwrap().path()).find(|p| p.extension().unwrap() == "tmp").unwrap();
    (path, temporary)
}

#[test]
fn proven_vault_link_recovers_once_and_keeps_in_place_annotations() {
    let (data, vault) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let snapshot = snap(vec![unit(1, "login.rs")]);
    let p = project_for(&Briefings::default(), &data, &snapshot);
    bind_vault(&p, vault.path());
    let (note, stage) = interrupted_export(&p, true);
    let edited = fs::read_to_string(&note).unwrap() + "\n手工批注";
    fs::write(&note, &edited).unwrap();
    let restarted = Project::new(KEY.into(), p.directory.clone());
    for _ in 0..2 {
        restarted.refresh().unwrap();
        restarted.export().unwrap();
        let book = restarted.view().unwrap();
        assert!(book.vault_attempt.is_none());
        assert_eq!(book.unwritten(&book.vault.as_ref().unwrap().target.id()).count(), 0);
        assert!(!stage.exists());
        assert_eq!(fs::read_to_string(&note).unwrap(), edited);
    }
}

#[test]
fn revision_created_before_restart_links_to_the_proven_previous_note() {
    let (data, vault) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut snapshot = snap(vec![unit(1, "login.rs")]);
    let p = project_for(&Briefings::default(), &data, &snapshot);
    bind_vault(&p, vault.path());
    let (note, stage) = interrupted_export(&p, true);
    let original = fs::read(&note).unwrap();
    snapshot.work_units[0].change_set.files[0].additions += 1;
    publish_revision(&p, &mut snapshot);
    let restarted = Project::new(KEY.into(), p.directory.clone());
    restarted.refresh().unwrap();
    assert_eq!(restarted.view().unwrap().items[0].revision, 2);
    restarted.export().unwrap();
    let second = note.with_file_name(vault::filename(&restarted.view().unwrap().items[0], 2));
    assert!(fs::read_to_string(second).unwrap().contains(note.file_name().unwrap().to_str().unwrap()));
    assert_eq!(fs::read(&note).unwrap(), original);
    assert!(!stage.exists());
}

#[test]
fn unknown_same_name_and_replaced_vault_links_never_gain_receipts() {
    for mode in ["before", "note", "stage", "pair"] {
        let (data, vault) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let p = project_for(&Briefings::default(), &data, &snap(vec![unit(1, "login.rs")]));
        bind_vault(&p, vault.path());
        let (note, stage) = interrupted_export(&p, mode != "before");
        let foreign = note.with_extension("original");
        fs::write(&foreign, b"foreign").unwrap();
        if matches!(mode, "note" | "pair") {
            fs::remove_file(&note).unwrap();
        }
        if matches!(mode, "stage" | "pair") {
            fs::remove_file(&stage).unwrap();
            fs::hard_link(&foreign, &stage).unwrap();
        }
        if mode != "stage" {
            fs::hard_link(&foreign, &note).unwrap();
        }
        fs::remove_file(foreign).unwrap();
        let expected = fs::read(&note).unwrap();
        let restarted = Project::new(KEY.into(), p.directory.clone());
        restarted.refresh().unwrap();
        assert!(restarted.export().unwrap_err().contains("同名"), "{mode}");
        let book = restarted.view().unwrap();
        assert_eq!(book.unwritten(&book.vault.as_ref().unwrap().target.id()).count(), 1);
        assert_eq!(fs::read(&note).unwrap(), expected);
        if matches!(mode, "stage" | "pair") {
            assert_eq!(fs::read(&stage).unwrap(), b"foreign");
        }
    }
}

#[test]
fn a_copied_intent_or_a_new_grant_cannot_claim_the_original_vault_link() {
    let (one, two, vault) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let snapshot = snap(vec![unit(1, "login.rs")]);
    let a = project_for(&Briefings::default(), &one, &snapshot);
    let b = project_for(&Briefings::default(), &two, &snapshot);
    bind_vault(&a, vault.path());
    let (note, stage) = interrupted_export(&a, true);
    let original = fs::read(&note).unwrap();
    fs::copy(a.directory.join(STORE), b.directory.join(STORE)).unwrap();
    b.refresh().unwrap();
    assert!(b.export().unwrap_err().contains("同名"));
    assert!(stage.exists());
    a.apply(Action::DisableVault).unwrap();
    assert!(a.view().unwrap().vault_attempt.is_none());
    a.export().unwrap();
    bind_vault(&a, vault.path());
    assert!(a.export().unwrap_err().contains("同名"));
    assert!(stage.exists());
    assert_eq!(fs::read(&note).unwrap(), original);
}

#[test]
fn restoring_previous_preferences_does_not_revive_a_cancelled_export() {
    let (data, vault) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let p = project_for(&Briefings::default(), &data, &snap(vec![unit(1, "login.rs")]));
    bind_vault(&p, vault.path());
    let (note, stage) = interrupted_export(&p, true);
    let original = fs::read(&note).unwrap();
    let preferences = p.view().unwrap().preferences.clone();
    confirm(&p, Proposal::Preferences { preferences: Preferences { learning: true, ..preferences.clone() } });
    confirm(&p, Proposal::Preferences { preferences });
    p.refresh().unwrap();
    assert!(p.view().unwrap().vault_attempt.is_none());
    assert!(p.export().unwrap_err().contains("同名"));
    assert!(stage.exists());
    assert_eq!(fs::read(&note).unwrap(), original);
}
