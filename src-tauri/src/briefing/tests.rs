use super::*;
use crate::cognition_store::CognitionSnapshot;
use crate::events::{Excerpt, NormalizedEvent, SCHEMA};
use crate::workunit::{ChangeScope, ChangeSet, FileChange, TestStatus, WorkUnit, WorkUnitMode};
use chrono::{Duration, Utc};
use model::{Time, Topic, Verification};

mod android;
mod integrity;
pub(super) mod mobile;
mod ownership;
mod reader;
mod scoped;

pub(super) const KEY: &str = "0123456789abcdef";
const SECRET: &str = "sk-FAKE_KEY_0123";
const WHEN: i64 = 1797206400;

#[test]
fn default_channels_are_off() {
    let book = Book::new(KEY);
    assert!(book.rss.is_none() && book.vault.is_none() && !book.preferences.learning);
}

pub(super) fn unit(n: usize, path: &str) -> WorkUnit {
    let mut u = WorkUnit {
        executions: Vec::new(),
        id: format!("wu_{n:016x}"),
        project_id: format!("proj_{KEY}"),
        session_id: "session".into(),
        agent: String::new(),
        goal: SECRET.into(),
        mode: WorkUnitMode::Control,
        start_at: WHEN,
        active_since: None,
        end_at: WHEN + n as i64,
        events: vec![format!("e-{n}")],
        change_set: ChangeSet::default(),
        tests: vec![],
    };
    if !path.is_empty() {
        u.change_set.scope = ChangeScope::WorktreeAtTurnEnd;
        u.change_set.files.push(FileChange { path: path.into(), additions: 2, ..Default::default() });
    }
    u
}

pub(super) fn snap(units: Vec<WorkUnit>) -> CognitionSnapshot {
    let insights = units.iter().flat_map(|u| crate::insight::analyze(u, &[])).collect();
    CognitionSnapshot::new(KEY, units, insights)
}

// Existing fixtures edit the previous version in place. Publish those
// changes against its actual ID, just like a second runtime save.
fn publish_revision(project: &Project, snapshot: &mut CognitionSnapshot) {
    let prior = std::mem::replace(&mut snapshot.snapshot_id, uuid::Uuid::new_v4().to_string());
    snapshot.saved_at = Utc::now().timestamp_millis();
    cognition_store::save_if_current(&project.directory, &snapshot.project_key, snapshot, Some(&prior)).unwrap();
}

fn clock() -> Time {
    Time::from_timestamp(WHEN + 300, 0).unwrap()
}

pub(super) fn add_check(u: &mut WorkUnit, status: TestStatus) {
    let evidence = format!("check-{}-{SECRET}", u.tests.len());
    u.events.push(evidence.clone());
    u.tests.push(crate::workunit::TestResult { name: format!("cargo test --token {SECRET}"), status, evidence });
}

pub(super) fn project_for(service: &Briefings, dir: &tempfile::TempDir, snapshot: &CognitionSnapshot) -> Arc<Project> {
    let key = &snapshot.project_key;
    let path = dir.path().join(key);
    cognition_store::save(&path, key, snapshot).unwrap();
    let project = service.project(key, path).unwrap();
    project.refresh().unwrap();
    project
}

fn confirm(project: &Project, proposal: Proposal) -> Option<String> {
    let p = project.preview(proposal).unwrap();
    let token = p["token"].as_str().unwrap().to_owned();
    project.apply(Action::Confirm { token }).unwrap().and_then(|v| v.password)
}

fn bind_vault(project: &Project, path: &std::path::Path) {
    confirm(project, Proposal::Vault { root: path.into(), folder: "KVBA/日报".into() });
}

/// Called only by the isolated state worker. Never inherit a real Vault,
/// user configuration, a listener or an application data directory.
pub(crate) fn test_vault_export(profile: &Path, vault: &Path) -> Result<PathBuf> {
    use crate::state::lease;
    let root = std::env::current_dir().unwrap().canonicalize().unwrap();
    assert_eq!(root.parent().unwrap(), std::env::temp_dir().canonicalize().unwrap());
    assert!(root.file_name().unwrap().to_str().unwrap().starts_with("kvba-writers-"));
    assert_eq!(profile, Path::new("profile"));
    assert_eq!(vault, Path::new("vault"));
    let (profile, vault) = (root.join(profile), root.join(vault));
    lease::check_directory(&vault).unwrap();
    let service = Briefings::with_lease(Arc::new(lease::exclusive(&profile).unwrap()));
    let dir = lease::project_directory(&profile, KEY).unwrap();
    let first = cognition_store::load(&dir, KEY).unwrap().is_none();
    if first {
        cognition_store::save_under_lease(&dir, KEY, &snap(vec![unit(1, "login.rs")]), None).unwrap();
    }
    let p = service.project(KEY, dir)?;
    p.refresh()?;
    if first {
        bind_vault(&p, &vault);
    }
    let book = p.view().unwrap();
    let target = &book.vault.as_ref().unwrap().target;
    assert_eq!(target.root, vault.canonicalize().unwrap());
    assert_eq!(target.folder, "KVBA/日报");
    let item = &book.items[0];
    let path = target.directory(KEY, item).join(vault::filename(item, item.revision));
    p.export()?;
    assert_eq!(p.view().unwrap().unwritten(&target.id()).count(), 0);
    Ok(path)
}

#[test]
fn ingestion_to_all_three_renderers_uses_fact_allowlist() {
    let project_path = format!("C:/private/{SECRET}");
    let key = crate::state::project_key(&project_path);
    let event = NormalizedEvent {
        execution: None,
        schema: SCHEMA.into(),
        id: format!("e-{SECRET}"),
        emitter: "codex".into(),
        event_type: "tool.completed".into(),
        tool_name: "bash".into(),
        project_path: project_path.clone(),
        session_id: SECRET.into(),
        ts: WHEN,
        excerpt: Excerpt { intent: format!("cargo test {SECRET}"), diff_head: "passed <script> http://10.1.2.3/".into(), ..Default::default() },
    }
    .sanitize()
    .unwrap();
    let mut boundary = event.clone();
    boundary.id = "end".into();
    boundary.event_type = "turn.ended".into();
    let events = [event, boundary].into_iter().collect();
    let completed = crate::workunit::aggregate_at_boundary(&events, "end").unwrap();
    let mut u = completed.work_unit;
    assert_eq!(u.tests[0].status, TestStatus::Unknown);
    u.change_set = unit(1, &format!("C:/private/login/{SECRET}.rs")).change_set;
    u.change_set.collection_error = Some(SECRET.into());
    let mut insights = crate::insight::analyze(&u, &completed.source_events);
    for i in &mut insights {
        i.conclusion = format!("{SECRET} <script> http://10.1.2.3/");
        i.importance = SECRET.into();
        i.suggested_action = SECRET.into();
    }
    let dir = tempfile::tempdir().unwrap();
    let service = Briefings::default();
    let p = project_for(&service, &dir, &CognitionSnapshot::new(&key, vec![u], insights));
    let book = p.view().unwrap();
    assert_eq!(book.items.len(), 1);
    let item = &book.items[0];
    assert_eq!(item.source_refs.len(), 3);
    assert_eq!(item.category, Topic::Authentication);
    let identity = qq::Identity::desktop();
    let mut session = qq::Session::confirm(&key, identity.clone()).unwrap();
    let outputs = [
        rss::xml("商城", &[item]),
        vault::markdown("商城", item, None),
        session.reply(&identity, &book, "今日简报", clock()).unwrap(),
        session.reply(&identity, &book, "详情 1", clock()).unwrap(),
    ];
    for output in &outputs {
        assert!(output.contains("未知"));
        assert!(!output.contains("通过"));
    }
    assert!(outputs[0].contains("快照中出现"));
    assert!(!outputs[0].contains("wu_") && !outputs[2].contains("ins_"));
    assert!(outputs[1].contains("wu_") && outputs[1].contains("ins_"));
    let stored = fs::read_to_string(p.directory.join(STORE)).unwrap();
    for output in outputs.iter().chain([&stored]) {
        for forbidden in [SECRET, "cargo test", "<script>", "private/", "10.1.2.3", "codex", "本轮新增", "未跑测试"] {
            assert!(!output.contains(forbidden), "unexpected {forbidden}");
        }
    }
}

#[test]
fn local_change_cards_share_only_verified_categories_and_skip_repeat_turns() {
    use crate::workunit::review::{Item, Kind, Review, Source};
    let mut initial = unit(1, "src/components/Settings.vue");
    initial.change_set.files.push(FileChange { path: "Cargo.lock".into(), ..Default::default() });
    let mut review = Review::default();
    review.page.items.push(Item {
        kind: Kind::Display,
        title: format!("本地标题 {SECRET}"),
        impact: format!("本地影响 {SECRET}"),
        check: format!("本地命令 {SECRET}"),
        sources: vec![Source { path: initial.change_set.files[0].path.clone(), line: Some(10), detail: SECRET.into() }],
    });
    initial.change_set.review = Some(review.clone());
    let mut repeated = unit(2, "src/components/Settings.vue");
    repeated.change_set.review = Some(Review::default());
    let mut absent = unit(3, "other.vue");
    absent.change_set.review = Some(review);
    // Include a lockfile in the first snapshot and a repeated dirty file in
    // the second. Only the first supported observation belongs in the feed.
    let snapshot = CognitionSnapshot::new(KEY, vec![initial, repeated, absent], vec![]);
    let dir = tempfile::tempdir().unwrap();
    let service = Briefings::default();
    let p = project_for(&service, &dir, &snapshot);
    let book = p.view().unwrap();
    assert_eq!(book.items.len(), 1);
    let item = &book.items[0];
    assert_eq!(item.verification, Verification::Unknown);
    assert_eq!(item.category, Topic::Interface);
    assert!(item.reading().title.contains("文件夹名"));
    assert!(item.reading().next_action.contains("切换"));
    let identity = qq::Identity::desktop();
    let mut session = qq::Session::confirm(KEY, identity.clone()).unwrap();
    for value in [
        rss::xml("示例", &[item]),
        vault::markdown("示例", item, None),
        session.reply(&identity, &book, "今日简报", clock()).unwrap(),
        session.reply(&identity, &book, "详情 1", clock()).unwrap(),
        fs::read_to_string(p.directory.join(STORE)).unwrap(),
    ] {
        for private in [SECRET, "本地标题", "本地影响", "本地命令", "Settings.vue", "Cargo.lock"] {
            assert!(!value.contains(private), "a desktop-only field was published");
        }
    }
}

#[test]
fn script_and_stream_briefings_keep_the_action_but_not_the_local_detail() {
    use crate::workunit::review::{Item, Kind, Review, Source};

    let mut u = unit(1, "private/package.json");
    u.change_set.files.push(FileChange { path: "private/reader.rs".into(), ..Default::default() });
    let mut review = Review::default();
    for (file, kind) in u.change_set.files.iter().zip([Kind::Script, Kind::Stream]) {
        review.page.items.push(Item {
            kind,
            title: format!("test · {SECRET}"),
            impact: format!("npm run test {SECRET}"),
            check: format!("cargo test chunk_check {SECRET}"),
            sources: vec![Source { path: file.path.clone(), line: Some(20), detail: format!("chunk_check {SECRET}") }],
        });
    }
    u.change_set.review = Some(review);
    let data = tempfile::tempdir().unwrap();
    let snapshot = CognitionSnapshot::new(KEY, vec![u], vec![]);
    let service = Briefings::default();
    let p = project_for(&service, &data, &snapshot);
    p.refresh().unwrap();
    let book = p.view().unwrap();
    assert_eq!(book.items.len(), 2);
    let id = qq::Identity::desktop();
    let mut session = qq::Session::confirm(KEY, id.clone()).unwrap();
    let listing = session.reply(&id, &book, "今日简报", clock()).unwrap();
    let mut published = vec![listing, fs::read_to_string(p.directory.join(STORE)).unwrap()];
    for (index, item) in book.items.iter().enumerate() {
        assert!(item.pending());
        assert_eq!(item.verification, Verification::Unknown);
        assert_eq!(item.revision, 1);
        let reading = item.reading();
        match item.category {
            Topic::Configuration => {
                assert!(reading.title.contains("脚本"));
                assert!(reading.next_action.contains("清单"));
            }
            Topic::Source => {
                assert!(reading.title.contains("流式"));
                assert!(reading.next_action.contains("分块"));
            }
            _ => panic!("unexpected topic"),
        }
        let command = format!("详情 {}", index + 1);
        for value in [rss::xml("示例", &[item]), vault::markdown("示例", item, None), session.reply(&id, &book, &command, clock()).unwrap()]
        {
            assert!(value.contains("未知") || (value.starts_with("简报详情 #") && value.contains("怎么判　") && value.contains("汉字")));
            published.push(value);
        }
    }
    for value in published {
        for hidden in [SECRET, "npm run", "chunk_check", "cargo test", "private/", "reader.rs", "package.json"] {
            assert!(!value.contains(hidden), "unexpected {hidden}");
        }
    }
}

#[test]
fn no_evidence_no_publication_and_no_guessing_from_command_names() {
    let mut invalid = unit(1, "code.rs");
    invalid.project_id = "proj_other".into();
    let mut unknown = unit(2, "");
    add_check(&mut unknown, TestStatus::Passed);
    unknown.events.clear();
    let mut format = unit(3, "ui.vue");
    format.change_set.formatting_only = true;
    let mut command = unit(4, "");
    add_check(&mut command, TestStatus::Unknown);
    let mut wrong_source = unit(5, "file.rs");
    wrong_source.id = SECRET.into();
    let snapshot = snap(vec![invalid, unknown, format, command, wrong_source, unit(6, "notes.tmp")]);
    let items = model::rebuild(&snapshot, &[], None);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].category, Topic::Checks);
    assert_eq!(items[0].verification, Verification::Unknown);
}

#[test]
fn distinct_evidence_sessions_topics_and_learning() {
    let mut change = unit(1, "a.rs");
    change.change_set.files.extend(unit(2, "Cargo.toml").change_set.files);
    let mut second = unit(2, "a.rs");
    second.session_id = "unrelated".into();
    let mut learning = unit(3, "a.rs");
    learning.mode = WorkUnitMode::Learning;
    let mut snapshot = snap(vec![change.clone(), change, second, learning, unit(4, "a.rs")]);
    snapshot.insights.reverse();
    let mut book = Book::new(KEY);
    book.items = model::rebuild(&snapshot, &[], None);
    assert_eq!(book.visible().count(), 4);
    assert_eq!(book.items.iter().filter(|i| i.category == Topic::Configuration).count(), 1);
    assert_eq!(book.items[0].source_refs[0], unit(4, "").id);
    book.preferences.learning = true;
    assert_eq!(book.visible().count(), 5);
    assert!(book.items.last().unwrap().learning && !book.items.last().unwrap().pending());
    let copy = model::rebuild(&snapshot, &book.items, None);
    assert_eq!(copy, book.items);
}

#[test]
fn verified_results_are_scoped_and_corrections_have_their_own_guid() {
    let mut u = unit(2, "test.rs");
    add_check(&mut u, TestStatus::Passed);
    let mut s = snap(vec![u]);
    let first = model::rebuild(&s, &[], None);
    assert_eq!(first[0].verification, Verification::Passed);
    s.work_units[0].change_set.files[0].additions += 1;
    let second = model::rebuild(&s, &first, None);
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].brief_id, first[0].brief_id);
    assert_eq!(second[0].published_at, first[0].published_at);
    assert_eq!(second[0].revision, 2);
    add_check(&mut s.work_units[0], TestStatus::Failed);
    let items = model::rebuild(&s, &second, None);
    assert_eq!(items.len(), 2);
    assert!(items.iter().all(|i| i.verification == Verification::Failed));
    let notice = items.iter().find(|i| i.correction_of.is_some()).unwrap();
    assert_ne!(notice.brief_id, first[0].brief_id);
    assert!(notice.description().contains(&first[0].brief_id));
    let mut book = Book::new(KEY);
    book.rss = Some(rss::Feed::new());
    book.items = items.clone();
    book.publish();
    assert_eq!(book.visible().count(), 1);
    assert_eq!(book.feed_items(book.rss.as_ref().unwrap()).count(), 2);
    assert_eq!(model::rebuild(&s, &items, None), items);
    s.work_units[0].tests[1].status = TestStatus::Skipped;
    assert_eq!(model::rebuild(&s, &items, None)[0].verification, Verification::Unknown);
}

#[test]
fn local_day_and_first_publication_are_independent() {
    let mut u = unit(1, "a.rs");
    let then = "2026-12-13T15:59:00Z".parse::<Time>().unwrap();
    u.end_at = then.timestamp();
    let s = snap(vec![u]);
    let zone = Some(chrono_tz::Asia::Shanghai);
    let items = model::rebuild(&s, &[], zone);
    let now = then + Duration::minutes(2);
    assert!(model::today(&items, now, zone).is_empty());
    assert_eq!(model::today(&items, now, Some(chrono_tz::UTC)).len(), 1);
    assert_eq!(model::rebuild(&s, &items, Some(chrono_tz::Asia::Tokyo)), items);
}

#[test]
fn qq_numbers_are_scoped_stable_and_short_lived() {
    let mut book = Book::new(KEY);
    book.preferences.timezone = "UTC".into();
    book.items = model::rebuild(&snap(vec![unit(1, "doc.md"), unit(2, "src/ui.rs"), unit(3, "db.rs"), unit(4, "login.rs")]), &[], None);
    let identity = qq::Identity::desktop();
    let mut group = identity.clone();
    group.private = false;
    assert!(qq::Session::confirm(KEY, group.clone()).is_none());
    let mut session = qq::Session::confirm(KEY, identity.clone()).unwrap();
    let now = clock();
    let first = session.reply(&identity, &book, "今日简报", now).unwrap();
    assert!(first.contains("今天有 4 条，3 条待确认"));
    assert!(!first.contains("4. ") && first.contains("3. "));
    assert!(session.reply(&identity, &book, "详情 4", now).unwrap().contains("已显示"));
    assert!(session.reply(&group, &book, "今日简报", now).is_none());
    let mut other = identity.clone();
    other.sender.push('x');
    assert!(session.reply(&other, &book, "详情 1", now).is_none());
    let mut other = identity.clone();
    other.conversation.push('x');
    assert!(session.reply(&other, &book, "下一页", now).is_none());
    assert!(session.reply(&identity, &Book::new("fedcba9876543210"), "详情 1", now).is_none());
    for bad in ["详情 0", "详情 -1", "详情 1; echo test", "启动 Agent", "help", "今日简报 1"] {
        assert!(session.reply(&identity, &book, bad, now).is_none());
    }
    let original = session.reply(&identity, &book, "详情 1", now).unwrap();
    let added = model::rebuild(&snap(vec![unit(30, "a.rs")]), &[], None);
    book.items.insert(0, added[0].clone());
    assert_eq!(session.reply(&identity, &book, "详情 1", now).unwrap(), original);
    assert!(session.reply(&identity, &book, "下一页", now).unwrap().contains("4. 项目文档"));
    assert!(session.reply(&identity, &book, "详情 1", now + Duration::minutes(10)).unwrap().contains("过期"));
    assert!(!session.reply(&identity, &book, "待确认", now).unwrap().contains("项目文档"));
    book.items[0].revision += 1;
    assert!(session.reply(&identity, &book, "详情 1", now).unwrap().contains("过期"));
}

#[test]
fn preview_is_project_bound_single_use_and_expires_on_revision() {
    let dir = tempfile::tempdir().unwrap();
    let p = project_for(&Briefings::default(), &dir, &snap(vec![unit(1, "login.rs")]));
    for alias in [SECRET, "https://intranet", "<script>", "a\nb", "token_ab", "127.0.0.1"] {
        assert!(
            p.preview(Proposal::Preferences { preferences: Preferences { alias: alias.into(), timezone: "".into(), learning: false } })
                .is_err()
        );
    }
    let preview = p.preview(Proposal::Rss).unwrap();
    assert!(preview["rss"]["sample"].as_str().unwrap().contains("登录"));
    let token = preview["token"].as_str().unwrap().to_owned();
    assert!(p.view().unwrap().rss.is_none());
    cognition_store::save(&p.directory, KEY, &snap(vec![unit(1, "ui.rs")])).unwrap();
    p.refresh().unwrap();
    assert!(p.apply(Action::Confirm { token }).is_err());
    assert!(p.view().unwrap().rss.is_none());
    let preview = p.preview(Proposal::Rss).unwrap();
    let token = preview["token"].as_str().unwrap().to_owned();
    let password = p.apply(Action::Confirm { token: token.clone() }).unwrap().unwrap().password.unwrap();
    assert!(p.apply(Action::Confirm { token }).is_err());
    assert!(!fs::read_to_string(p.directory.join(STORE)).unwrap().contains(&password));
    assert!(!p.status(true).unwrap().to_string().contains(&password));
}

#[test]
fn stale_preferences_cannot_restore_a_revoked_feed_after_another_instance_saved() {
    let dir = tempfile::tempdir().unwrap();
    let p = project_for(&Briefings::default(), &dir, &snap(vec![unit(1, "login.rs")]));
    confirm(&p, Proposal::Rss);
    let preview =
        p.preview(Proposal::Preferences { preferences: Preferences { alias: "新名称".into(), timezone: "".into(), learning: false } }).unwrap();
    let other = Project::new(KEY.into(), p.directory.clone());
    other.refresh().unwrap();
    other.apply(Action::DisableRss).unwrap();
    let path = p.directory.join(STORE);
    let revoked = fs::read(&path).unwrap();
    assert!(p.apply(Action::Confirm { token: preview["token"].as_str().unwrap().into() }).is_err());
    assert!(p.view().is_none());
    assert_eq!(fs::read(&path).unwrap(), revoked);
    p.refresh().unwrap();
    assert!(p.view().unwrap().rss.is_none());
    assert_ne!(p.view().unwrap().preferences.alias, "新名称");
}

#[test]
fn stale_vault_authorization_cannot_stage_a_note_after_revocation() {
    let data = tempfile::tempdir().unwrap();
    let vault = tempfile::tempdir().unwrap();
    let p = project_for(&Briefings::default(), &data, &snap(vec![unit(1, "login.rs")]));
    confirm(&p, Proposal::Vault { root: vault.path().into(), folder: "KVBA".into() });
    let other = Project::new(KEY.into(), p.directory.clone());
    other.refresh().unwrap();
    other.apply(Action::DisableVault).unwrap();
    assert!(p.export().is_err());
    assert!(!vault.path().join("KVBA").exists());
    assert!(p.view().is_none());
    p.refresh().unwrap();
    assert!(p.view().unwrap().vault.is_none());
}

#[test]
fn stale_confirmations_never_overwrite_a_deleted_or_broken_book() {
    for replacement in [None, Some(b"{".as_slice())] {
        let dir = tempfile::tempdir().unwrap();
        let p = project_for(&Briefings::default(), &dir, &snap(vec![unit(1, "login.rs")]));
        let token = p.preview(Proposal::Rss).unwrap()["token"].as_str().unwrap().into();
        let path = p.directory.join(STORE);
        if let Some(bytes) = replacement {
            fs::write(&path, bytes).unwrap();
        } else {
            fs::remove_file(&path).unwrap();
        }
        assert!(p.apply(Action::Confirm { token }).is_err());
        assert!(p.view().is_none());
        assert_eq!(fs::read(&path).ok().as_deref(), replacement);
        assert_eq!(p.refresh().is_ok(), replacement.is_none());
        assert!(p.view().is_none_or(|book| book.rss.is_none()));
    }
}

#[test]
fn stale_preview_cannot_survive_rebuilding_a_missing_book_even_when_contents_match() {
    let dir = tempfile::tempdir().unwrap();
    let p = project_for(&Briefings::default(), &dir, &snap(vec![unit(1, "login.rs")]));
    let token = p.preview(Proposal::Rss).unwrap()["token"].as_str().unwrap().into();
    fs::remove_file(p.directory.join(STORE)).unwrap();
    p.refresh().unwrap();
    assert!(p.apply(Action::Confirm { token }).is_err());
    assert!(p.view().unwrap().rss.is_none());
}

#[test]
fn existing_noncanonical_books_remain_writable_after_refresh() {
    let dir = tempfile::tempdir().unwrap();
    let p = project_for(&Briefings::default(), &dir, &snap(vec![unit(1, "login.rs")]));
    confirm(&p, Proposal::Rss);
    let path = p.directory.join(STORE);
    let mut json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    json["pages"] = serde_json::Value::Null;
    json["qq"] = serde_json::Value::Null;
    fs::write(&path, serde_json::to_vec_pretty(&json).unwrap()).unwrap();
    p.refresh().unwrap();
    assert!(p.view().unwrap().rss.is_some());
    p.apply(Action::DisableRss).unwrap();
    p.refresh().unwrap();
    assert!(p.view().unwrap().rss.is_none());
    assert!(!fs::read_to_string(path).unwrap().contains("fileHash"));
}

#[test]
fn stale_confirmation_does_not_consume_a_newer_preview() {
    let dir = tempfile::tempdir().unwrap();
    let p = project_for(&Briefings::default(), &dir, &snap(vec![unit(1, "login.rs")]));
    let token = || p.preview(Proposal::Rss).unwrap()["token"].as_str().unwrap().to_owned();
    let (old, fresh) = (token(), token());
    assert!(p.apply(Action::Confirm { token: old }).is_err());
    assert!(p.view().unwrap().rss.is_none());
    assert!(p.apply(Action::Confirm { token: fresh.clone() }).unwrap().is_some());
    assert!(p.apply(Action::Confirm { token: fresh }).is_err());
    assert_eq!(p.view().unwrap().rss.as_ref().unwrap().credentials.len(), 1);
}

#[test]
fn corrupted_or_mismatched_storage_does_not_publish_or_get_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let p = project_for(&Briefings::default(), &dir, &snap(vec![unit(1, "login.rs")]));
    confirm(&p, Proposal::Rss);
    let path = p.directory.join(STORE);
    let valid = fs::read_to_string(&path).unwrap();
    for malformed in ["{".to_owned(), valid.replace(KEY, "bbbbbbbbbbbbbbbb"), valid.replace("\"version\":1", "\"version\":2")] {
        fs::write(&path, &malformed).unwrap();
        assert!(p.refresh().is_err());
        assert!(p.view().is_none());
        assert_eq!(fs::read_to_string(&path).unwrap(), malformed);
    }
    fs::write(&path, &valid).unwrap();
    fs::write(p.directory.join("cognition.json"), "{").unwrap();
    assert!(p.refresh().is_err());
    assert!(p.view().is_none());
    assert_eq!(fs::read_to_string(&path).unwrap(), valid);
}

#[test]
fn vault_restart_retry_revision_and_disable_preserve_annotations() {
    let data = tempfile::tempdir().unwrap();
    let vault = tempfile::tempdir().unwrap();
    let mut s = snap(vec![unit(1, "src/login.rs")]);
    let p = project_for(&Briefings::default(), &data, &s);
    let preview = p.preview(Proposal::Vault { root: vault.path().into(), folder: "KVBA".into() }).unwrap();
    assert!(!vault.path().join("KVBA").exists());
    let token = preview["token"].as_str().unwrap().to_owned();
    p.apply(Action::Confirm { token }).unwrap();
    p.export().unwrap();
    let first = PathBuf::from(preview["vault"]["path"].as_str().unwrap());
    let original = fs::read_to_string(&first).unwrap();
    assert_eq!(preview["vault"]["sample"].as_str().unwrap(), original);
    let edited = original.replace("- [ ]", "- [x]") + "\n人工批注";
    fs::write(&first, &edited).unwrap();
    let restarted = Project::new(KEY.into(), p.directory.clone());
    restarted.refresh().unwrap();
    restarted.export().unwrap();
    let book = restarted.view().unwrap();
    let i = &book.items[0];
    assert_eq!(i.revision, 1);
    assert_eq!(i.verification, Verification::Unknown);
    assert_eq!(fs::read_dir(first.parent().unwrap()).unwrap().count(), 1);
    s.work_units[0].change_set.files[0].additions += 5;
    publish_revision(&p, &mut s);
    restarted.refresh().unwrap();
    restarted.export().unwrap();
    restarted.export().unwrap();
    let second = first.with_file_name(vault::filename(i, 2));
    let revision = fs::read_to_string(second).unwrap();
    assert!(revision.contains(&format!("({}.md)", i.brief_id)));
    assert!(!revision.contains("人工批注"));
    assert_eq!(fs::read_to_string(&first).unwrap(), edited);
    restarted.apply(Action::DisableVault).unwrap();
    restarted.export().unwrap();
    assert!(restarted.view().unwrap().vault.is_none());
    assert_eq!(fs::read_dir(first.parent().unwrap()).unwrap().count(), 2);
}

#[test]
fn vault_rejects_unsafe_folders_and_never_replaces_racing_user_notes() {
    let data = tempfile::tempdir().unwrap();
    let vault = tempfile::tempdir().unwrap();
    let p = project_for(&Briefings::default(), &data, &snap(vec![unit(1, "view.vue")]));
    for folder in ["", "/", "D:/other", "..", "KVBA/../escape", "A\\B", ".obsidian", "NUL", "A//B", "name:stream"] {
        assert!(p.preview(Proposal::Vault { root: vault.path().into(), folder: folder.into() }).is_err());
    }
    bind_vault(&p, vault.path());
    let book = p.view().unwrap();
    let target = &book.vault.as_ref().unwrap().target;
    let item = &book.items[0];
    let file = target.directory(KEY, item).join(vault::filename(item, 1));
    let staged = vault::Staged::write(target, KEY, item, "generated").unwrap();
    fs::write(&file, "我的笔记").unwrap();
    assert!(staged.commit().is_err());
    drop(staged);
    assert!(p.export().is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), "我的笔记");
    assert_eq!(fs::read_dir(file.parent().unwrap()).unwrap().count(), 1);
}

#[test]
fn vault_does_not_follow_directory_links() {
    let data = tempfile::tempdir().unwrap();
    let vault = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let p = project_for(&Briefings::default(), &data, &snap(vec![unit(1, "view.vue")]));
    bind_vault(&p, vault.path());
    let link = vault.path().join("KVBA");
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.path(), &link).unwrap();
    #[cfg(windows)]
    {
        let status = std::process::Command::new("powershell.exe")
            .env("LINK", &link)
            .env("DEST", outside.path())
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "New-Item -ItemType Junction -Path $env:LINK -Target $env:DEST -ErrorAction Stop | Out-Null",
            ])
            .status()
            .unwrap();
        assert!(status.success());
    }
    assert!(p.export().is_err());
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn rss_real_http_authorization_caching_isolation_and_offline_vault() {
    use reqwest::header::{CONTENT_TYPE, ETAG, IF_NONE_MATCH};
    let dir = tempfile::tempdir().unwrap();
    let vault = tempfile::tempdir().unwrap();
    let service = Arc::new(Briefings::default());
    let mut s = snap((1..=53).map(|n| unit(n, "login.rs")).collect());
    let p = project_for(&service, &dir, &s);
    let first = confirm(&p, Proposal::Rss).unwrap();
    let second = confirm(&p, Proposal::Rss).unwrap();
    let book = p.view().unwrap();
    let feed = book.rss.as_ref().unwrap();
    assert_eq!(feed.published.len(), 50);
    let mut snapshot = snap(vec![unit(1, "hidden.rs")]);
    snapshot.project_key = "abcdef0123456789".into();
    snapshot.project.key = snapshot.project_key.clone();
    snapshot.work_units[0].project_id = format!("proj_{}", snapshot.project_key);
    let other = project_for(&service, &dir, &snapshot);
    let other_password = confirm(&other, Proposal::Rss).unwrap();
    bind_vault(&p, vault.path());
    vault.close().unwrap();
    assert!(p.export().is_err());
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, rss::router(&service)).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().timeout(std::time::Duration::from_secs(5)).build().unwrap();
    let url = format!("{base}/feeds/{}", feed.id);
    let get = |password: &str| client.get(&url).basic_auth("kvba", Some(password));
    for bad in [client.get(&url), client.get(&url).header("X-KVBA-Token", "not-an-rss-secret"), get(&other_password), get("invalid")] {
        let response = bad.header(IF_NONE_MATCH, "*").send().await.unwrap();
        assert_eq!(response.status(), 401);
        assert_eq!(response.text().await.unwrap(), "");
    }
    assert_eq!(client.post(&url).send().await.unwrap().status(), 405);
    assert_eq!(client.post(format!("{base}/kvba/events")).send().await.unwrap().status(), 404);
    let response = get(&first).send().await.unwrap();
    assert_eq!(response.status(), 200);
    let tag = response.headers()[ETAG].clone();
    assert_eq!(response.headers()[CONTENT_TYPE], "application/rss+xml; charset=utf-8");
    let body = response.text().await.unwrap();
    assert_eq!(body.matches("<item>").count(), 50);
    assert_eq!(body.matches("<guid isPermaLink=\"false\">").count(), 50);
    assert!(body.contains(&book.items[0].published_at.to_rfc2822()));
    assert!(body.contains("下一步") && body.contains("未知"));
    assert!(!body.contains(&book.items[52].brief_id));
    assert!(!body.contains(&first) && !body.contains(&feed.id));
    let mut reader = quick_xml::Reader::from_str(&body);
    while reader.read_event().unwrap() != quick_xml::events::Event::Eof {}
    p.refresh().unwrap();
    let cached = get(&second).header(IF_NONE_MATCH, format!("\"old\", W/{}", tag.to_str().unwrap())).send().await.unwrap();
    assert_eq!(cached.status(), 304);
    assert_eq!(cached.headers()[ETAG], tag);
    assert_eq!(cached.text().await.unwrap(), "");
    p.apply(Action::Revoke { id: feed.credentials[0].id.clone() }).unwrap();
    assert_eq!(get(&first).header(IF_NONE_MATCH, &tag).send().await.unwrap().status(), 401);
    assert_eq!(get(&second).send().await.unwrap().text().await.unwrap(), body);
    // Continue committing and publishing new work while the Vault is absent.
    s.work_units.push(unit(55, "app.vue"));
    publish_revision(&p, &mut s);
    p.refresh().unwrap();
    let changed = get(&second).header(IF_NONE_MATCH, &tag).send().await.unwrap();
    assert_eq!(changed.status(), 200);
    assert_ne!(changed.headers()[ETAG], tag);
    assert!(changed.text().await.unwrap().contains("界面"));
    p.apply(Action::DisableRss).unwrap();
    assert_eq!(get(&second).send().await.unwrap().status(), 401);
    p.refresh().unwrap();
    assert!(p.view().unwrap().rss.is_none());
    assert!(p.view().unwrap().vault.is_some());
    server.abort();
}

#[test]
fn rss_never_embeds_markup() {
    let xml = rss::xml("A <tag> & \"quote\" '", &[]);
    assert!(xml.contains("A &lt;tag&gt; &amp; &quot;quote&quot; &apos;"));
    assert!(!xml.contains("<tag>"));
}

#[test]
fn only_structured_risk_signals_with_matching_evidence_are_published() {
    let u = unit(1, "");
    let event = NormalizedEvent {
        id: u.events[0].clone(),
        excerpt: Excerpt { intent: SECRET.into(), has_api_call: true, has_error_path: true, ..Default::default() },
        ..Default::default()
    };
    let insights = crate::insight::analyze(&u, &[event]);
    let mut snapshot = CognitionSnapshot::new(KEY, vec![u], insights);
    let items = model::rebuild(&snapshot, &[], None);
    assert_eq!(items.len(), 1);
    assert!(items[0].reading().title.contains("外部 API、异常路径"));
    assert!(!items[0].description().contains(SECRET));
    snapshot.work_units[0].events.clear();
    assert!(model::rebuild(&snapshot, &items, None).is_empty());
}

#[test]
fn conflicting_note_does_not_block_unrelated_exports() {
    let data = tempfile::tempdir().unwrap();
    let vault = tempfile::tempdir().unwrap();
    let p = project_for(&Briefings::default(), &data, &snap(vec![unit(1, "ui.vue"), unit(2, "login.rs")]));
    bind_vault(&p, vault.path());
    let book = p.view().unwrap();
    let target = &book.vault.as_ref().unwrap().target;
    let location = |i: &BriefItem| target.directory(KEY, i).join(vault::filename(i, i.revision));
    let original = location(&book.items[0]);
    fs::create_dir_all(original.parent().unwrap()).unwrap();
    fs::write(&original, "私人记录").unwrap();
    assert!(p.export().is_err());
    assert_eq!(fs::read_to_string(&original).unwrap(), "私人记录");
    assert!(location(&book.items[1]).is_file());
    assert_eq!(p.status(false).unwrap()["vault"]["remaining"], 1);
}

/// Local, repeatable evaluation. CI checkouts may not contain the history.
/// No checkout/reset, reading notes, calling providers or opening network ports.
#[test]
#[ignore = "requires the full repository history through 05b0db6"]
fn replay_repository_history() {
    use std::process::Command;
    fn git(args: &[&str]) -> String {
        let output = Command::new("git").args(["--no-optional-locks", "-c", "core.quotepath=false", "-C", ".."]).args(args).output().unwrap();
        assert!(output.status.success(), "repository history unavailable");
        String::from_utf8(output.stdout).unwrap()
    }
    let commits = git(&["rev-list", "--no-merges", "--reverse", "05b0db6553fbd2aef68fc0e4505fef455347e4ca"]);
    let mut units = vec![];
    let mut labels = BTreeMap::new();
    for (index, sha) in commits.lines().enumerate() {
        let stat = git(&["show", "--format=%ct", "--no-ext-diff", "--no-textconv", "--no-renames", "--numstat", sha, "--"]);
        let mut files = BTreeMap::new();
        crate::workunit::git::merge_numstat(&mut files, stat.as_bytes());
        if files.is_empty() {
            continue;
        }
        let mut u = unit(index, "");
        u.session_id = format!("history-{index}");
        u.end_at = stat.lines().next().unwrap().parse().unwrap();
        u.start_at = u.end_at;
        u.goal.clear();
        u.change_set.scope = ChangeScope::WorktreeAtTurnEnd;
        u.change_set.files = files.into_values().collect();
        let non_blank = git(&[
            "show",
            "--format=",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--numstat",
            "--ignore-blank-lines",
            "--ignore-space-at-eol",
            sha,
            "--",
        ]);
        u.change_set.formatting_only = if u.change_set.files.iter().all(|file| file.path.ends_with(".rs")) {
            let patch = git(&["show", "--format=", "--no-ext-diff", "--no-textconv", "--no-renames", "--no-color", "--unified=0", sha, "--"]);
            crate::workunit::layout::only_layout(&patch)
        } else {
            non_blank.trim().is_empty()
        };
        labels.insert(u.id.clone(), &sha[..7]);
        units.push(u);
    }
    assert!(units.len() >= 20);
    let data = tempfile::tempdir().unwrap();
    let vault = tempfile::tempdir().unwrap();
    let s = snap(units);
    let project = project_for(&Briefings::default(), &data, &s);
    confirm(&project, Proposal::Rss);
    bind_vault(&project, vault.path());
    project.export().unwrap();
    project.refresh().unwrap();
    project.export().unwrap();
    let book = project.view().unwrap();
    let items = &book.items;
    let mut seen = std::collections::BTreeSet::new();
    let mut empty = 0;
    let mut topics = BTreeMap::new();
    let mut texts = std::collections::BTreeSet::new();
    let mut repeat = 0;
    for u in &s.work_units {
        let rows = items.iter().filter(|i| i.source_refs[0] == u.id).collect::<Vec<_>>();
        if rows.is_empty() {
            empty += 1
        }
        for item in &rows {
            assert!(seen.insert(&item.brief_id));
            assert_eq!(item.verification, Verification::Unknown);
            assert_eq!(item.revision, 1);
            *topics.entry(item.category).or_insert(0usize) += 1;
            if !texts.insert((item.reading().title, item.description())) {
                repeat += 1
            }
        }
        println!("{} | {} | {:?}", labels[&u.id], rows.len(), rows.iter().map(|i| i.category).collect::<Vec<_>>());
    }
    let feed = book.rss.as_ref().unwrap();
    assert_eq!(book.exported.values().next().unwrap().len(), items.len());
    assert_eq!(feed.published.len(), items.len().min(50));
    println!(
        "nonempty={} empty_projections={empty} briefs={} pending={} duplicate_text={repeat} rss={} exported={} topics={topics:?}",
        s.work_units.len(),
        items.len(),
        items.iter().filter(|i| i.pending()).count(),
        feed.published.len(),
        book.exported.values().next().unwrap().len()
    );
}

#[cfg(all(windows, target_env = "msvc"))]
#[link(name = "resource", kind = "static", modifiers = "-bundle")]
unsafe extern "C" {}

/// Run separately. Requires a Windows desktop runtime and the local RSS port.
/// No windows, tray, application plugins, production data or external requests.
#[cfg(windows)]
#[test]
#[ignore = "Windows Tauri integration, run in a dedicated test process"]
fn windows_ingest_to_rss() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration as Timeout;
    use tauri::Manager;
    struct Capture;
    static LEAK: AtomicBool = AtomicBool::new(false);
    static EXPORTED: AtomicBool = AtomicBool::new(false);
    impl log::Log for Capture {
        fn enabled(&self, _: &log::Metadata) -> bool {
            true
        }
        fn log(&self, record: &log::Record) {
            let text = record.args().to_string();
            if text.contains(SECRET) {
                LEAK.store(true, Ordering::SeqCst);
            }
            if text.contains("target=obsidian error=export") {
                EXPORTED.store(true, Ordering::SeqCst);
            }
        }
        fn flush(&self) {}
    }
    log::set_logger(&Capture).unwrap();
    log::set_max_level(log::LevelFilter::Info);
    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let vault = tempfile::tempdir().unwrap();
    let path = repo.path().to_str().unwrap();
    assert!(std::process::Command::new("git").args(["init", "-q", path]).status().unwrap().success());
    fs::write(repo.path().join("login.rs"), SECRET).unwrap();
    let mut context = tauri::generate_context!();
    context.config_mut().app.windows.clear();
    let app = tauri::Builder::default().any_thread().build(context).unwrap();
    let state = crate::state::AppState::init_in(app.handle(), dir.path().to_owned()).unwrap();
    app.manage(state.clone());
    state.core.lock().project_live(path).facts = Some(crate::memory::Facts::default());
    let key = crate::state::project_key(path);
    let p = state.briefings.project(&key, state.ensure_project_dir(path).unwrap()).unwrap();
    p.refresh().unwrap();
    assert!(state.briefings.listener.lock().is_none());
    let password = confirm(&p, Proposal::Rss).unwrap();
    bind_vault(&p, vault.path());
    vault.close().unwrap();
    state.briefings.sync_listener().unwrap();
    crate::http::start_server(app.handle());
    tauri::async_runtime::block_on(async {
        let wait = || tokio::time::sleep(Timeout::from_millis(25));
        tokio::time::timeout(Timeout::from_secs(5), async {
            while state.endpoint.get().is_none() {
                wait().await;
            }
        })
        .await
        .unwrap();
        let endpoint = state.endpoint.get().unwrap();
        let client = reqwest::Client::builder().no_proxy().timeout(Timeout::from_secs(4)).build().unwrap();
        let url = format!("http://127.0.0.1:{}/kvba/events", endpoint.port);
        for (n, kind) in ["tool.completed", "turn.ended", "turn.ended"].iter().enumerate() {
            let event = NormalizedEvent {
                execution: None,
                schema: SCHEMA.into(),
                id: if n == 0 { "tool".into() } else { "end".into() },
                project_path: path.into(),
                session_id: "session".into(),
                emitter: "opencode".into(),
                event_type: kind.to_string(),
                ts: WHEN,
                tool_name: "bash".into(),
                excerpt: Excerpt { intent: format!("cargo test {SECRET}"), ..Default::default() },
            };
            let response = client.post(&url).header("X-KVBA-Token", &endpoint.event_token).json(&event).send().await.unwrap();
            assert_eq!(response.status(), 200);
            if n == 2 {
                assert_eq!(response.json::<serde_json::Value>().await.unwrap()["duplicate"], true)
            }
        }
        tokio::time::timeout(Timeout::from_secs(15), async {
            while !EXPORTED.load(Ordering::SeqCst) {
                wait().await;
            }
        })
        .await
        .unwrap();
        let book = p.view().unwrap();
        assert_eq!(book.items.len(), 1);
        let feed = book.rss.as_ref().unwrap();
        let url = format!("http://{}/feeds/{}", rss::ADDRESS, feed.id);
        let get = || client.get(&url).basic_auth("kvba", Some(&password));
        let body = get().send().await.unwrap().text().await.unwrap();
        assert!(body.contains("登录") && body.contains("快照中出现") && body.contains("结果未知"));
        assert!(!body.contains(SECRET) && !body.contains(&endpoint.event_token));
        assert!(!LEAK.load(Ordering::SeqCst));
        assert_eq!(state.core.lock().events_ingested, 2);
        state.core.lock().queue.clear();
        assert_eq!(get().send().await.unwrap().text().await.unwrap(), body);
        p.apply(Action::DisableRss).unwrap();
        assert_eq!(get().send().await.unwrap().status(), 401);
        state.briefings.sync_listener().unwrap();
        assert!(state.briefings.listener.lock().is_none());
    });
}
