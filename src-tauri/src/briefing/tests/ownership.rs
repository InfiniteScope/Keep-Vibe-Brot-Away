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
