use super::super::Book;
use super::super::tests::{KEY, project_for, snap, unit};
use super::*;

#[test]
fn local_qr_renders_without_network() {
    let code = qr::encode(format!("KVBA1:{DEMO}:{}:{}", "1".repeat(32), "A".repeat(43))).unwrap();
    let data = json!(code);
    let path = data["path"].as_str().unwrap();
    assert!(data["size"].as_u64().unwrap() > 20 && path.starts_with('M'));
    assert!(path.bytes().all(|b| b.is_ascii_digit() || b"Mhv- z".contains(&b)));
    if let Some(path) = std::env::var_os("KVBA_UI_EVIDENCE") {
        let file = std::path::PathBuf::from(path).join("dummy-qr.json");
        std::fs::write(file, serde_json::to_vec(&code).unwrap()).unwrap();
    }
}

const DEMO: &str = "example/kvba-pages-lab";

#[test]
fn only_dedicated_project_sites_are_valid_targets() {
    for bad in [
        "",
        "a",
        "a/b/c",
        "a/..",
        "a/../b",
        "-user/test",
        "a/../",
        "a/.git",
        "a/user.github.io",
        "https://github.com/a/b",
        "a/path?query",
        "a/target#branch",
        "a\\b",
        "a/b\n",
        "a//b",
    ] {
        assert!(!valid_repo(bad));
    }
    let marker = include_bytes!("../../../../adapters/github-pages/site/kvba-site.json");
    let mut pages = json!({"source":{"branch":"main","path":"/"},"html_url":site_url(DEMO)});
    assert!(github::site_matches(DEMO, &pages, marker));
    assert!(!github::site_matches(DEMO, &pages, br#"{"encryptedOnly":false}"#));
    assert!(!github::site_matches("other/target", &pages, marker));
    pages["source"]["path"] = json!("/docs");
    assert!(!github::site_matches(DEMO, &pages, marker));
}

#[test]
fn sealed_rss_authenticates_channel_revision_and_payload() {
    let channel = Channel::new(KEY, DEMO.into()).unwrap();
    let second = Channel::new(KEY, DEMO.into()).unwrap();
    let text = "虚构简报";
    let bytes = channel.encrypt(KEY, 1, text.as_bytes()).unwrap();
    assert_eq!(channel.verify(KEY, &bytes).unwrap(), (1, text.as_bytes().to_vec()));
    assert!(channel.verify("different", &bytes).is_none());
    assert!(second.verify(KEY, &bytes).is_none());
    assert_ne!(bytes, channel.encrypt(KEY, 1, text.as_bytes()).unwrap());
    assert!(!std::str::from_utf8(&bytes).unwrap().contains(text));
    for field in ["v", "seq", "nonce", "data"] {
        let mut tampered: Value = serde_json::from_slice(&bytes).unwrap();
        tampered[field] = if field == "v" || field == "seq" { json!(2) } else { json!("AAAAAAAAAAAAAAAA") };
        assert!(channel.verify(KEY, &serde_json::to_vec(&tampered).unwrap()).is_none());
    }
    let mut moved = channel.clone();
    moved.repo = "other/target".into();
    assert!(moved.pair(KEY).is_err());
    assert!(moved.encrypt(KEY, 1, text.as_bytes()).is_err());
}

#[test]
fn approval_restart_noop_coalescing_and_disable_stay_local() {
    use super::super::{Action, Briefings, Proposal, STORE};
    let dir = tempfile::tempdir().unwrap();
    let mut failed = unit(1, "login.rs");
    super::super::tests::add_check(&mut failed, crate::workunit::TestStatus::Failed);
    let p = project_for(&Briefings::default(), &dir, &snap(vec![failed]));
    let content = |book: &Book| p.plan(book, Utc::now()).xml(&book.preferences.alias);
    let preview = p.preview(Proposal::Pages { repo: DEMO.into() }).unwrap();
    assert!(p.view().unwrap().pages.is_none());
    assert!(preview["pages"]["sample"].as_str().unwrap().contains("登录"));
    p.apply(Action::Confirm { token: preview["token"].as_str().unwrap().into() }).unwrap();
    let book = p.view().unwrap();
    assert!(book.rss.is_none() && book.vault.is_none());
    let channel = book.pages.as_ref().unwrap();
    let pairing = channel.pair(KEY).unwrap();
    let key = pairing.text.rsplit(':').next().unwrap();
    assert_eq!(key.len(), 43);
    for public in
        [preview.to_string(), p.status(false).unwrap().to_string(), std::fs::read_to_string(p.directory.join(STORE)).unwrap(), content(&book)]
    {
        assert!(!public.contains(key) && !public.contains("KVBA1:"));
    }
    p.refresh().unwrap();
    assert!(p.view().unwrap().pages.as_ref().unwrap().pair(KEY).unwrap().text == pairing.text);
    let mut next = (*book).clone();
    next.pages.as_mut().unwrap().receipt = Some(Receipt {
        sha: "0".repeat(40),
        digest: digest(content(&book).as_bytes()),
        seq: 1,
        sent: Utc::now(),
        marks: p.plan(&book, Utc::now()).marks(&book.preferences.alias),
    });
    p.save(next.clone()).unwrap();
    let wait = || match p.publication(&p.view().unwrap(), &channel.id, Utc::now()) {
        Ok(Publication::Wait(wake)) => Ok(wake),
        Ok(Publication::Send { .. }) => panic!("unexpected publication"),
        Err(e) => Err(e),
    };
    assert_eq!(wait().unwrap(), None);
    let mut expired = next.clone();
    expired.mobile.clear();
    expired.items.clear();
    p.save(expired).unwrap();
    assert_eq!(wait().unwrap(), None);
    next.preferences.alias = "编辑后的别名".into();
    p.save(next).unwrap();
    assert!(wait().unwrap().unwrap() > 0);
    p.apply(Action::DisablePages).unwrap();
    assert!(p.view().unwrap().pages.is_none());
    assert!(wait().is_err());
}

fn offline_retry() -> (tempfile::TempDir, Arc<Project>, CognitionSnapshot, Time) {
    use super::super::{Briefings, tests::add_check};
    let dir = tempfile::tempdir().unwrap();
    let mut live = ProjectLive::default();
    let mut failed = unit(1, "");
    add_check(&mut failed, TestStatus::Failed);
    assert!(live.record(&failed, &[]));
    let p = project_for(&Briefings::default(), &dir, &live.snapshot(KEY));
    let mut book = (*p.view().unwrap()).clone();
    let mut channel = Channel::new(KEY, DEMO.into()).unwrap();
    let sent = Time::from_timestamp(failed.end_at, 0).unwrap();
    let now = sent + chrono::Duration::hours(1);
    let plan = p.plan(&book, sent);
    assert_eq!(plan.ready.len(), 1);
    assert!(plan.ready[0].urgent());
    let old = plan.xml(&book.preferences.alias);
    assert!(old.contains("待确认"));
    // Retain the original on-disk mark format so this also exercises receipts
    // created before the offline recovery fix.
    let e = plan.ready[0];
    let old_mark = format!("{}|{}|{}|{}|{}", e.id, e.due, e.learning(), e.reading.title, e.reading.html());
    channel.receipt = Some(Receipt {
        sha: "0".repeat(40),
        digest: digest(old.as_bytes()),
        seq: 1,
        sent,
        marks: vec![(String::new(), digest(book.preferences.alias.as_bytes())), (e.unit.clone(), digest(old_mark.as_bytes()))],
    });
    book.pages = Some(channel);
    p.save(book).unwrap();

    let mut passed = unit(2, "");
    add_check(&mut passed, TestStatus::Passed);
    assert!(live.record(&passed, &[]));
    for n in 3..=103 {
        let mut other = unit(n, "");
        other.session_id = "busy".into();
        other.end_at += QUIET;
        other.start_at = other.end_at;
        assert!(live.record(&other, &[]));
    }
    let s = live.snapshot(KEY);
    assert!(s.unresolved().groups.is_empty());
    assert!(s.project.cursor.as_ref().unwrap().at >= passed.end_at + QUIET);
    cognition_store::save(&p.directory, KEY, &s).unwrap();
    p.refresh().unwrap();
    let book = p.view().unwrap();
    assert!(p.plan(&book, now).ready.is_empty());
    (dir, p, s, now)
}

#[test]
fn an_offline_retry_still_replaces_the_published_failure_after_both_turns_retire() {
    let (_dir, p, _, now) = offline_retry();
    let mut book = (*p.view().unwrap()).clone();
    let id = book.pages.as_ref().unwrap().id.clone();
    let Publication::Send { xml, seq, hash, marks, .. } = p.publication(&book, &id, now).unwrap() else {
        panic!("the last remote edition still says 待确认 after the verified retry");
    };
    assert_eq!(seq, 2);
    assert!(!xml.contains("待确认"));
    let channel = book.pages.as_mut().unwrap();
    assert!(channel.settled_alert);
    channel.record_publication(Receipt { sha: "1".repeat(40), digest: hash, seq, sent: now, marks });
    assert!(!channel.settled_alert);
    assert!(matches!(p.publication(&book, &id, now), Ok(Publication::Wait(None))));
}

#[test]
fn removing_a_verified_alert_still_coalesces_recent_editions() {
    let (_dir, p, _, now) = offline_retry();
    let mut book = (*p.view().unwrap()).clone();
    let channel = book.pages.as_mut().unwrap();
    let id = channel.id.clone();
    // The original alert can have been delivered late after a long outage.
    channel.receipt.as_mut().unwrap().sent = now - chrono::Duration::seconds(INTERVAL - 1);
    assert!(matches!(p.publication(&book, &id, now), Ok(Publication::Wait(Some(1)))));
    assert!(matches!(p.publication(&book, &id, now + chrono::Duration::seconds(1)), Ok(Publication::Send { seq: 2, .. })));
}

#[test]
fn stale_receipts_without_exact_alert_proof_do_not_force_an_upload() {
    let (_dir, p, snapshot, now) = offline_retry();
    let mut book = (*p.view().unwrap()).clone();
    let channel = book.pages.as_mut().unwrap();
    let id = channel.id.clone();
    let mut raw = serde_json::to_value(&*channel).unwrap();
    assert!(raw.get("settledAlert").is_none());
    raw["receipt"].as_object_mut().unwrap().remove("marks");
    let mut legacy: Channel = serde_json::from_value(raw).unwrap();
    legacy.observe_recoveries(&snapshot, &[]);
    assert!(!legacy.settled_alert);
    // The same work unit can also have published a script change or report.
    channel.receipt.as_mut().unwrap().marks[1].1 = digest(b"another edition from this turn");
    channel.observe_recoveries(&snapshot, &[]);
    assert!(!channel.settled_alert);
    assert!(matches!(p.publication(&book, &id, now), Ok(Publication::Wait(None))));
}

#[test]
fn an_activity_hold_prevents_premature_clearing_of_an_archived_alert() {
    let (_dir, p, snapshot, _) = offline_retry();
    let (session, digest) = snapshot.project.checks.digests.first_key_value().unwrap();
    p.holds.lock().insert(session.clone(), (digest.through + 1, digest.through + 200));
    p.refresh().unwrap();
    let book = p.view().unwrap();
    let channel = book.pages.as_ref().unwrap();
    assert!(!channel.settled_alert);
    let now = Time::from_timestamp(digest.through + QUIET, 0).unwrap();
    assert!(p.plan(&book, now).ready.iter().any(|e| e.urgent()));
    assert!(matches!(p.publication(&book, &channel.id, now), Ok(Publication::Wait(Some(200)))));
}

/// Cross-language check. Only the test APK reads these generated fictional assets.
/// Never use a workstation's channel, project directory, gh or a network connection.
#[tokio::test]
#[ignore = "generates encrypted fixtures for the separate Android instrumentation APK"]
async fn android_editions() {
    use super::super::{Briefings, tests::add_check};
    use crate::workunit::TestStatus::{Failed, Passed};
    let ch = Channel::new(KEY, DEMO.into()).unwrap();
    // Isolated cross-repository runs should not rotate an existing test pairing.
    let dir = std::env::var_os("KVBA_READER_FIXTURE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/reader-fixture"));
    assert!(dir.is_absolute(), "KVBA_READER_FIXTURE must be an absolute test directory");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("example.code"), ch.pairing_text(KEY).unwrap()).unwrap();
    let origin = Utc::now().timestamp() - 8000;
    let check = |n, offset, commands: &[&str], status| {
        let mut u = unit(n, "private/auth.rs");
        u.start_at = origin + offset - 1;
        u.end_at = origin + offset;
        for command in commands {
            add_check(&mut u, status);
            u.tests.last_mut().unwrap().name = format!("{command} --fake-argument");
        }
        u
    };
    let mut history = vec![];
    let project = |history: &Vec<crate::workunit::WorkUnit>, second| {
        let temp = tempfile::tempdir().unwrap();
        let p = project_for(&Briefings::default(), &temp, &snap(history.clone()));
        let book = p.view().unwrap();
        p.plan(&book, chrono::DateTime::from_timestamp(origin + second, 0).unwrap()).xml("星河试读")
    };
    let export = |seq, xml: String| {
        for text in ["--fake-argument", "auth.rs", "FAKE_KEY", "npm run"] {
            assert!(!xml.contains(text));
        }
        let wire = ch.encrypt(KEY, seq, xml.as_bytes()).unwrap();
        assert_eq!(ch.verify(KEY, &wire).unwrap(), (seq, xml.into_bytes()));
        std::fs::write(dir.join(format!("example-{seq}.json")), wire).unwrap();
    };
    export(1, project(&history, 0));
    history.push(check(1, 0, &["npm run typecheck", "cargo test"], Failed));
    let urgent = project(&history, 1);
    export(2, urgent.clone());
    history.push(check(2, 300, &["cargo test"], Passed));
    history.push(check(3, 720, &[], Passed));
    assert_eq!(project(&history, 1619), urgent);
    let partial = project(&history, 1620);
    assert!(partial.contains("还有 1 项待复查（类型检查）"));
    export(3, partial.clone());
    history.push(check(4, 1900, &["npm run typecheck"], Passed));
    assert_eq!(project(&history, 2799), partial);
    let closed = project(&history, 2800);
    assert!(closed.contains("已复查") && !closed.contains("待确认"));
    export(4, closed);
    history.push(check(5, 3000, &["npm run typecheck"], Failed));
    let regression = project(&history, 3000);
    assert!(regression.contains("第一处类型错误") && regression.contains("类型检查再次失败"));
    export(5, regression);
    let mut changes = super::super::tests::mobile::manifest_turns().await;
    for (i, u) in changes.iter_mut().enumerate() {
        u.id = format!("wu_{:016x}", i + 6);
        u.start_at = origin + 4200 + (i as i64) * 60;
        u.end_at = u.start_at;
        u.session_id = "manifests".into();
    }
    let [removed, repeat, restored] = changes;
    history.push(removed);
    let alerts = project(&history, 4200);
    assert_eq!(alerts.matches("<category>待确认").count(), 3);
    export(6, alerts.clone());
    history.extend([repeat, restored]);
    assert_eq!(project(&history, 5219), alerts);
    let fixed = project(&history, 5220);
    assert_eq!(fixed.matches("<category>已恢复").count(), 2);
    export(7, fixed);
    history.push(check(9, 5300, &["cargo test --no-run"], Failed));
    let compile = project(&history, 5300);
    assert!(compile.contains("Rust 测试编译失败"));
    export(8, compile.clone());

    use super::super::tests::mobile::changed;
    use crate::workunit::review::Kind;
    history.extend([
        changed(10, origin + 5400, Kind::Action),
        changed(11, origin + 5500, Kind::ReadingFilter),
        check(12, 5600, &["npm run typecheck"], Passed),
    ]);
    assert_eq!(project(&history, 6499), compile);
    let mixed = project(&history, 6500);
    assert_eq!(mixed.matches("<category>待确认").count(), 1);
    assert!(mixed.contains("还有 1 项待复查（Rust 测试编译）"));
    export(9, mixed.clone());
    let mut workflows = super::super::tests::mobile::workflow_turn().await;
    workflows.start_at = origin + 6600;
    workflows.end_at = workflows.start_at;
    history.push(workflows);
    assert_eq!(project(&history, 7499), mixed);
    let workflows = project(&history, 7500);
    assert!(workflows.contains("工作流新增自动测试步骤，配置了产物上传"));
    assert!(!workflows.contains("npm test") && !workflows.contains("artifact@") && !workflows.contains(".github"));
    export(10, workflows);
}
