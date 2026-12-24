use super::*;

fn reject_book(p: &Project, damaged: &Book) {
    let path = p.directory.join(STORE);
    let bytes = serde_json::to_vec(damaged).unwrap();
    fs::write(&path, &bytes).unwrap();
    assert_eq!(p.refresh(), Err(INVALID));
    assert!(p.view().is_none());
    assert!(fs::read(path).unwrap() == bytes);
}

#[test]
fn correction_cannot_overwrite_an_unrelated_brief_on_refresh() {
    let dir = tempfile::tempdir().unwrap();
    let s = snap(vec![unit(1, "login.rs"), unit(2, "db.rs")]);
    let p = project_for(&Briefings::default(), &dir, &s);
    confirm(&p, Proposal::Rss);
    let mut book = (*p.view().unwrap()).clone();
    let id = book.items.iter().find(|i| i.source_refs[0] == s.work_units[1].id).unwrap().brief_id.clone();
    // Reusing the first item's GUID for the second item's notice would hide the first.
    book.items.iter_mut().find(|i| i.source_refs[0] == s.work_units[0].id).unwrap().correction_of = Some(id);
    reject_book(&p, &book);
}

#[test]
fn duplicate_brief_ids_cannot_override_saved_revisions() {
    let dir = tempfile::tempdir().unwrap();
    let p = project_for(&Briefings::default(), &dir, &snap(vec![unit(1, "login.rs")]));
    let mut book = (*p.view().unwrap()).clone();
    let mut duplicate = book.items[0].clone();
    duplicate.revision += 1;
    book.items.push(duplicate);
    reject_book(&p, &book);
}

#[test]
fn only_the_last_correction_survives_later_edits_and_restart() {
    let dir = tempfile::tempdir().unwrap();
    let mut u = unit(1, "login.rs");
    add_check(&mut u, TestStatus::Passed);
    let p = project_for(&Briefings::default(), &dir, &snap(vec![u.clone()]));
    confirm(&p, Proposal::Rss);
    let save = |u: &WorkUnit| {
        cognition_store::save(&p.directory, KEY, &snap(vec![u.clone()])).unwrap();
        p.refresh().unwrap();
    };
    u.tests[0].status = TestStatus::Failed;
    save(&u);
    u.tests[0].status = TestStatus::Passed;
    save(&u);
    u.change_set.files[0].additions += 1;
    save(&u);
    let restarted = Project::new(KEY.into(), p.directory.clone());
    restarted.refresh().unwrap();
    let book = restarted.view().unwrap();
    let original = book.visible().next().unwrap();
    let notice = book.items.iter().find(|i| i.correction_of.is_some()).unwrap();
    assert_eq!((original.revision, notice.revision), (4, 2));
    assert_eq!(notice.brief_id, format!("{}-c3", original.brief_id));
    assert_eq!(book.feed_items(book.rss.as_ref().unwrap()).count(), 2);
    let mut damaged = (*book).clone();
    damaged.items = vec![notice.clone()];
    reject_book(&restarted, &damaged);
    for suffix in ["0", "1", "5", "03", "2-c3"] {
        let mut invalid = notice.clone();
        invalid.brief_id = format!("{}-c{suffix}", original.brief_id);
        damaged.items = vec![original.clone(), invalid];
        reject_book(&restarted, &damaged);
    }
    let mut second = notice.clone();
    second.brief_id = format!("{}-c2", original.brief_id);
    damaged.items = vec![original.clone(), notice.clone(), second];
    reject_book(&restarted, &damaged);
}

#[test]
fn rss_credential_ids_must_identify_a_single_grant_across_kinds() {
    let dir = tempfile::tempdir().unwrap();
    let p = project_for(&Briefings::default(), &dir, &snap(vec![]));
    confirm(&p, Proposal::Rss);
    reader::issue_link(&p);
    let mut damaged = (*p.view().unwrap()).clone();
    let credentials = &mut damaged.rss.as_mut().unwrap().credentials;
    credentials[1].id = credentials[0].id.clone();
    reject_book(&p, &damaged);
}

#[test]
fn an_rss_secret_cannot_remain_authorized_under_another_id() {
    let dir = tempfile::tempdir().unwrap();
    let p = project_for(&Briefings::default(), &dir, &snap(vec![]));
    confirm(&p, Proposal::Rss);
    let legacy = p.view().unwrap().rss.as_ref().unwrap().credentials[0].id.clone();
    assert!(!fs::read_to_string(p.directory.join(STORE)).unwrap().contains("\"kind\""));
    p.refresh().unwrap();
    let private = reader::issue_link(&p);
    confirm(&p, Proposal::Rss);
    p.apply(Action::Revoke { id: legacy.clone() }).unwrap();
    p.refresh().unwrap();
    let book = p.view().unwrap();
    assert!(!book.granted(&legacy) && book.granted(&private.id));
    for credential in &book.rss.as_ref().unwrap().credentials {
        let mut damaged = (*book).clone();
        let mut duplicate = credential.clone();
        duplicate.id = nonce();
        damaged.rss.as_mut().unwrap().credentials.push(duplicate);
        reject_book(&p, &damaged);
    }
}
