use super::*;
use crate::events::NormalizedEvent;
use serde_json::{Value, json};
use std::io::Write;

mod retry;

const SESSION: &str = "11111111-2222-4333-8444-555555555555";
const FIRST: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
const SECOND: &str = "aaaaaaaa-bbbb-4ccc-8ddd-ffffffffffff";
const TEXT: &str = "do-not-store-any-dialogue";
const NOW: i64 = 1_800_000_000_000;

struct Fixture {
    _dir: tempfile::TempDir,
    repo: String,
    home: PathBuf,
    file: PathBuf,
    watcher: Observer,
}

fn record(ms: i64, kind: &str, payload: Value) -> String {
    let timestamp = chrono::DateTime::from_timestamp_millis(NOW + ms).unwrap().to_rfc3339();
    let value = json!({"timestamp":timestamp,"ordinal":19,"type":kind,"payload":payload});
    format!("{value}\n")
}

fn header(repo: &str) -> String {
    record(-1000, "session_meta", json!({"id":SESSION,"cwd":repo,"source":"vscode","base_instructions":TEXT}))
}

fn start(repo: &str, id: &str, ms: i64) -> String {
    record(ms, "event_msg", json!({"type":"task_started","turn_id":id})) + &record(ms + 1, "turn_context", json!({"turn_id":id,"cwd":repo}))
}

fn finish(id: &str, ms: i64) -> String {
    record(ms, "event_msg", json!({"type":"task_complete","turn_id":id,"last_agent_message":TEXT}))
}

fn append(file: &Path, data: &str) {
    fs::OpenOptions::new().append(true).create(true).open(file).unwrap().write_all(data.as_bytes()).unwrap();
}

fn kinds(events: &[NormalizedEvent]) -> Vec<&str> {
    events.iter().map(|ev| ev.event_type.as_str()).collect()
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("sessions");
        let day = home.join("2023/01/12");
        fs::create_dir_all(&day).unwrap();
        let file = day.join("rollout-main.jsonl");
        let repo = dir.path().join("授权的 repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        let repo = repository_root(repo.to_str().unwrap()).unwrap();
        let watcher = Observer::new(repo.clone(), NOW);
        Self { _dir: dir, repo, home, file, watcher }
    }
    fn poll(&mut self, delta: i64) -> (Phase, Vec<NormalizedEvent>) {
        let batch = self.watcher.poll(&self.home, NOW + delta);
        (batch.activity.phase, batch.events)
    }
}

#[test]
fn adapter_wire_and_typed_events_have_identical_desktop_semantics() {
    assert_eq!(kvba_codex_local::SCHEMA, crate::events::SCHEMA);
    assert_eq!(EMITTER, "codex-local");
    let mut f = Fixture::new();
    append(&f.file, &(header(&f.repo) + &start(&f.repo, FIRST, 1000) + &finish(FIRST, 3000)));
    let wire = f.watcher.source.poll(&f.home, NOW + 3000);
    assert!(wire.complete);
    assert_eq!(wire.events.len(), 2);
    assert_eq!(wire.events[0].id, "0cea388382c2ff6115aa484c3ae1db2a");
    assert_eq!(wire.events[1].id, "8bed59990aaf26f2f2350cef5764c98b");
    let mut events = VecDeque::new();
    for item in wire.events {
        let bytes = serde_json::to_vec(&item).unwrap();
        let decoded = serde_json::from_slice::<NormalizedEvent>(&bytes).unwrap().sanitize().unwrap();
        let direct = NormalizedEvent::from(item).sanitize().unwrap();
        assert_eq!(serde_json::to_value(&decoded).unwrap(), serde_json::to_value(&direct).unwrap());
        assert!(direct.execution.is_none() && direct.excerpt.intent.is_empty());
        assert_eq!(direct.session_id, "60b8d54178c4c6232afb4b61");
        events.push_back(direct);
    }
    let turn = workunit::aggregate_at_boundary(&events, &events[1].id).unwrap();
    assert_eq!(turn.work_unit.events.len(), 2);
    assert!(turn.work_unit.tests.is_empty());
    assert_eq!(turn.work_unit.project_id, format!("proj_{}", project_key(&f.repo)));
}

#[test]
fn loss_of_repository_grant_prevents_polling_and_retiring_openers() {
    let mut f = Fixture::new();
    append(&f.file, &(header(&f.repo) + &start(&f.repo, FIRST, 1)));
    let root = Path::new(&f.repo);
    fs::rename(root.join(".git"), root.join("disconnected")).unwrap();
    let batch = f.watcher.poll(&f.home, NOW + 3);
    assert!(!batch.complete && batch.events.is_empty());
    assert_eq!(batch.activity.phase, Phase::Unavailable);
    fs::rename(root.join("disconnected"), root.join(".git")).unwrap();
    assert_eq!(kinds(&f.poll(4).1), ["turn.started"]);
}

#[test]
fn private_activity_bridges_a_busy_turn_but_respects_a_full_quiet_interval() {
    for (idle, expected) in [(899, 0), (900, 1400)] {
        let mut f = Fixture::new();
        let activity = record(500_000, "response_item", json!({"text": TEXT}));
        let finish_at = (500 + idle) * 1000;
        append(&f.file, &(header(&f.repo) + &start(&f.repo, FIRST, 0) + &activity + &finish(FIRST, finish_at)));
        let (_, events) = f.poll(finish_at);
        assert_eq!(kinds(&events), ["turn.started", "turn.ended"]);
        let encoded = serde_json::to_string(&events).unwrap();
        assert!(!encoded.contains(TEXT));
        let replay: VecDeque<NormalizedEvent> = serde_json::from_str(&encoded).unwrap();
        let unit = crate::workunit::aggregate_at_boundary(&replay, &events[1].id).unwrap().work_unit;
        assert_eq!(unit.active_since.unwrap_or(unit.start_at), NOW / 1000 + expected);
        let mut untrusted = events[1].clone();
        untrusted.emitter = "third-party".into();
        assert_eq!(untrusted.active_since(), untrusted.ts);
    }
}

#[test]
fn first_poll_keeps_turns_finished_since_opt_in_and_skips_the_disconnected_gap() {
    let mut f = Fixture::new();
    append(
        &f.file,
        &(header(&f.repo) + &start(&f.repo, FIRST, -1200) + &finish(FIRST, -400) + &start(&f.repo, SECOND, 300) + &finish(SECOND, 1000)),
    );
    let link = Connection { generation: 2, since_ms: NOW };
    f.watcher = Observer::resume(Some(f.watcher), f.repo.clone(), link, NOW + 1800);
    let (_, events) = f.poll(1800);
    assert_eq!(kinds(&events), ["turn.started", "turn.ended"]);
    let mut restart = Observer::resume(None, f.repo.clone(), Connection::default(), NOW + 2100);
    assert!(restart.poll(&f.home, NOW + 2100).events.is_empty());
}

#[test]
fn joins_open_turn_without_replaying_history_or_conversation() {
    let mut f = Fixture::new();
    append(&f.file, &(header(&f.repo) + &start(&f.repo, FIRST, -900) + &finish(FIRST, -600) + &start(&f.repo, SECOND, -500)));
    let (phase, mut events) = f.poll(0);
    assert_eq!(phase, Phase::Active);
    assert_eq!(kinds(&events), ["turn.started"]);
    assert!(f.poll(2).1.is_empty());
    let fake = json!({"type":"message","text":TEXT,"data":finish(SECOND, 3)});
    append(&f.file, &record(3, "response_item", fake));
    assert_eq!(f.poll(4).0, Phase::Active);
    append(&f.file, &finish(SECOND, 5));
    let (phase, ending) = f.poll(5);
    assert_eq!(phase, Phase::Ended);
    assert_eq!(kinds(&ending), ["turn.ended"]);
    events.extend(ending);
    let encoded = serde_json::to_string(&events).unwrap();
    for raw in [TEXT, FIRST, SECOND, SESSION] {
        assert!(!encoded.contains(raw));
    }
    assert!(events.iter().all(|ev| ev.project_path == f.repo && ev.clone().sanitize().is_ok()));
    append(&f.file, &finish(SECOND, 5));
    assert!(f.poll(6).1.is_empty());
    f.watcher = Observer::new(f.repo.clone(), NOW + 7);
    assert_eq!(f.poll(7).0, Phase::Waiting);
    assert!(f.poll(8).1.is_empty());
}

#[test]
fn exact_project_required_in_both_headers_and_turns() {
    let mut f = Fixture::new();
    let other = format!("{}-other", f.repo);
    append(&f.file, &(header(&other) + &start(&f.repo, FIRST, 1) + &finish(FIRST, 10)));
    let second = f.file.with_file_name("rollout-secondary.jsonl");
    append(&second, &(header(&f.repo) + &start(&other, SECOND, 2) + &finish(SECOND, 12)));
    let third = f.file.with_file_name("rollout-unconfirmed.jsonl");
    append(&third, &(header(&f.repo) + &record(3, "event_msg", json!({"type":"task_started","turn_id":FIRST})) + &finish(FIRST, 25)));
    let (phase, events) = f.poll(30);
    assert_eq!(phase, Phase::Waiting);
    assert!(events.is_empty());
    assert!(validate_project("relative").is_err());
    assert!(validate_project(&other).is_err());
    assert!(validate_project(&f.repo).is_ok());
}

#[test]
fn partial_records_quiet_resume_and_aborted_turns() {
    let mut f = Fixture::new();
    let header = header(&f.repo);
    append(&f.file, &header[..12]);
    assert_eq!(f.poll(0).0, Phase::Waiting);
    append(&f.file, &(header[12..].to_owned() + &start(&f.repo, FIRST, 0)));
    let (_, mut events) = f.poll(1);
    assert_eq!(f.poll(130_000).0, Phase::Quiet);
    let live = record(130_001, "token_usage_record", json!({}));
    append(&f.file, &live[..20]);
    assert_eq!(f.poll(130_001).0, Phase::Quiet);
    append(&f.file, &live[20..]);
    assert_eq!(f.poll(130_002).0, Phase::Active);
    append(&f.file, &finish(SECOND, 130_003));
    assert!(f.poll(130_003).1.is_empty());
    append(&f.file, &record(130_004, "event_msg", json!({"type":"turn_aborted","turn_id":FIRST})));
    let (phase, interrupted) = f.poll(130_004);
    assert_eq!(phase, Phase::Interrupted);
    assert_eq!(kinds(&interrupted), ["turn.aborted"]);
    assert!(!crate::workunit::is_completion_boundary(&interrupted[0]));
    events.extend(interrupted);
    append(&f.file, &(start(&f.repo, SECOND, 130_005) + &finish(SECOND, 130_020)));
    let (_, completed) = f.poll(130_020);
    assert_eq!(kinds(&completed), ["turn.started", "turn.ended"]);
    let id = completed[1].id.clone();
    events.extend(completed);
    let unit = crate::workunit::aggregate_at_boundary(&events.into(), &id).unwrap();
    assert_eq!(unit.source_events.len(), 2);
}

#[tokio::test]
async fn manual_preview_prefers_visible_effects_and_does_not_read_outside_the_checkout() {
    use crate::workunit::{ChangeScope, ChangeSet, FileChange, review};
    let f = Fixture::new();
    let root = Path::new(&f.repo);
    let paths = |names: &[&str]| ChangeSet {
        scope: ChangeScope::WorktreeAtTurnEnd,
        files: names.iter().map(|p| FileChange { path: p.to_string(), ..Default::default() }).collect(),
        ..Default::default()
    };
    fs::write(root.join("display.vue"), r#"<label><input type="checkbox"><span>显示行号</span></label>"#).unwrap();
    fs::write(root.join("technical.rs"), "#[test]\nfn check_record() {}\npub fn record() {}").unwrap();
    let all = paths(&["display.vue", "technical.rs"]);
    for manual in [false, true] {
        let result = review::inspect(&f.repo, &all, None, manual).await.unwrap();
        assert_eq!(result.page.items.len(), 1);
        assert!(result.page.items[0].check.contains("行号"));
        assert!(result.page.items[0].check.contains("出现和消失"));
        assert!(!result.page.items[0].check.contains("勾选状态"));
        assert!(result.page.initial);
    }
    let technical = paths(&["technical.rs"]);
    assert!(review::inspect(&f.repo, &technical, None, false).await.unwrap().page.items.is_empty());
    assert!(!review::inspect(&f.repo, &technical, None, true).await.unwrap().page.items.is_empty());
    let other = root.parent().unwrap().join("other.vue");
    fs::copy(root.join("display.vue"), other).unwrap();
    fs::create_dir_all(root.join("nested/.git")).unwrap();
    fs::copy(root.join("display.vue"), root.join("nested/also.vue")).unwrap();
    let hidden = paths(&["../other.vue", "nested/also.vue", ".env", ".git/secret.ts", "README.md"]);
    let page = review::inspect(&f.repo, &hidden, None, true).await.unwrap().page;
    assert!(page.items.is_empty());
    assert!(page.examples.iter().all(|s| s.path == "README.md" || s.path == "nested/also.vue"));
}

#[test]
fn visibility_toggle_preserves_local_turn_and_forgets_other_rows() {
    let mut f = Fixture::new();
    append(&f.file, &(header(&f.repo) + &start(&f.repo, FIRST, 1)));
    let outside = f.file.with_file_name("rollout-other.jsonl");
    let data = (header("other") + &start("other", SECOND, 2)).replace(SESSION, "bbbbbbbb-2222-4333-8444-555555555555");
    append(&outside, &data);
    assert_eq!(kinds(&f.poll(3).1), ["turn.started"]);
    f.watcher.set_visibility(true, false);
    let batch = f.watcher.poll(&f.home, NOW + 4);
    assert_eq!(batch.activity.sessions.len(), 2);
    assert!(batch.events.is_empty());
    f.watcher.set_visibility(false, false);
    append(&f.file, &finish(FIRST, 5));
    append(&outside, &finish(SECOND, 6));
    let batch = f.watcher.poll(&f.home, NOW + 7);
    assert_eq!(kinds(&batch.events), ["turn.ended"]);
    assert_eq!(batch.activity.sessions.len(), 1);
    assert!(batch.activity.sessions[0].linked && batch.activity.recent.is_empty());
}

#[test]
fn a_closed_turn_explains_why_the_queue_can_stay_empty() {
    let mut f = Fixture::new();
    append(&f.file, &(header(&f.repo) + &start(&f.repo, FIRST, 1) + &finish(FIRST, 5)));
    let batch = f.watcher.poll(&f.home, NOW + 10);
    let mut core = crate::state::Core::empty(crate::settings::Settings { codex_project: Some(f.repo.clone()), ..Default::default() });
    core.codex = batch.activity;
    let end_id = batch.events[1].id.clone();
    let events = batch.events.into();
    let mut unit = crate::workunit::aggregate_at_boundary(&events, &end_id).unwrap().work_unit;
    core.project_live(&f.repo).events = events;
    assert_eq!(last_check(&core), Some("checking"));
    unit.change_set.scope = crate::workunit::ChangeScope::WorktreeAtTurnEnd;
    core.project_live(&f.repo).work_units.push_back(unit.clone());
    assert_eq!(last_check(&core), Some("clean"));
    unit.change_set.collection_error = Some("test error".into());
    core.project_live(&f.repo).work_units.push_back(unit.clone());
    assert_eq!(last_check(&core), Some("gitError"));
    unit.change_set.files.push(crate::workunit::FileChange { path: "test.rs".into(), ..Default::default() });
    core.project_live(&f.repo).work_units.push_back(unit);
    assert_eq!(last_check(&core), Some("filtered"));
    core.settings.codex_project = None;
    assert_eq!(last_check(&core), None);
}

#[cfg(windows)]
#[test]
#[ignore = "Windows Tauri integration, run in a dedicated test process"]
fn windows_repository_to_card() {
    check_windows_card(None, Expected::Card);
}

#[cfg(windows)]
#[test]
#[ignore = "Only for an authorized working tree with visible changes; temporary KVBA state"]
fn windows_readonly_worktree_to_card() {
    check_windows_card(Some(authorized_checkout()), Expected::Card);
}

#[cfg(windows)]
#[test]
#[ignore = "Windows Tauri integration, only manual evidence expected"]
fn windows_preview_only_changes() {
    check_windows_card(None, Expected::Manual);
}

#[cfg(windows)]
#[test]
#[ignore = "Only for an authorized working tree with manual evidence and no automatic findings"]
fn windows_readonly_worktree_preview() {
    check_windows_card(Some(authorized_checkout()), Expected::Manual);
}

#[cfg(windows)]
fn authorized_checkout() -> String {
    let project = std::env::var("KVBA_VERIFY_CODEX_PROJECT").unwrap();
    validate_project(&project).unwrap();
    assert_eq!(
        fs::canonicalize(&project).unwrap(),
        fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap()).unwrap(),
        "this smoke test only accepts this checkout"
    );
    project
}

#[cfg(windows)]
#[derive(PartialEq)]
enum Expected {
    Card,
    Manual,
}

#[cfg(windows)]
fn check_windows_card(readonly: Option<String>, expected: Expected) {
    use tauri::{Listener, Manager};
    let mut f = Fixture::new();
    let data = tempfile::tempdir().unwrap();
    let temp_repo = f.repo.clone();
    if let Some(project) = &readonly {
        f.repo.clone_from(project);
        f.watcher = Observer::new(project.clone(), NOW);
    } else {
        assert!(std::process::Command::new("git").args(["init", "-q", &temp_repo]).status().unwrap().success());
    }
    let mut context = tauri::generate_context!();
    context.config_mut().app.windows.clear();
    let app = tauri::Builder::default().any_thread().build(context).unwrap();
    let state = AppState::init_in(app.handle(), data.path().to_owned()).unwrap();
    app.manage(state.clone());
    let (tx, changes) = std::sync::mpsc::channel();
    app.listen("activity:changed", move |_| {
        let _ = tx.send(());
    });
    let (tx, cards) = std::sync::mpsc::channel();
    app.listen("card:new", move |_| {
        let _ = tx.send(());
    });
    let (tx, updates) = std::sync::mpsc::channel();
    app.listen("card:updated", move |_| {
        let _ = tx.send(());
    });
    {
        let mut core = state.core.lock();
        core.settings.codex_project = Some(f.repo.clone());
        core.settings.codex_all_sessions = true;
    }
    f.watcher.set_visibility(true, false);
    let key = crate::state::project_key(&f.repo);

    let other = "outside-status-only";
    let foreign = f.file.with_file_name("rollout-other.jsonl");
    let data = (header(other) + &start(other, SECOND, 1)).replace(SESSION, "bbbbbbbb-2222-4333-8444-555555555555");
    append(&foreign, &data);
    append(&f.file, &(header(&f.repo) + &start(&f.repo, FIRST, 1)));
    deliver(&state, f.watcher.poll(&f.home, NOW + 10));
    let stats = crate::state::stats_info(app.state());
    assert_eq!(stats.codex.phase, Phase::Active);
    {
        let mut core = state.core.lock();
        let link = core.connection;
        let mut prefs = core.settings.clone();
        prefs.codex_show_names = true;
        apply_settings(&mut core, prefs);
        assert_eq!(link, core.connection);
        assert_eq!(core.projects[&key].openings.len(), 1);
        let mut prefs = core.settings.clone();
        prefs.codex_show_names = false;
        apply_settings(&mut core, prefs);
    }
    assert_eq!(stats.codex.sessions.len(), 2);
    assert!(stats.codex_all_sessions);
    assert!(!serde_json::to_string(&stats).unwrap().contains(other));
    changes.recv_timeout(Duration::from_secs(1)).expect("activity must reach Tauri listeners");
    assert_eq!(stats.events_ingested, 1);
    assert_eq!(stats.active_project, f.repo);
    assert!(state.core.lock().queue.is_empty());
    assert!(!state.project_dir(&f.repo).join("cognition.json").exists());

    append(&foreign, &finish(SECOND, 12));
    deliver(&state, f.watcher.poll(&f.home, NOW + 13));
    let stats = crate::state::stats_info(app.state());
    assert_eq!(stats.codex.sessions[1].phase, Phase::Ended);
    assert_eq!(stats.codex.phase, Phase::Active);
    assert_eq!(stats.events_ingested, 1);
    assert!(!state.project_dir(other).exists());
    // An old notify hook cannot ingest text or start a second Git check
    // alongside the local observer, for either directory.
    for project in [other, &f.repo] {
        let legacy = NormalizedEvent {
            schema: crate::events::SCHEMA.to_owned(),
            emitter: "codex-notify".into(),
            event_type: "turn.ended".into(),
            ts: NOW / 1000,
            project_path: project.to_owned(),
            ..Default::default()
        };
        assert!(EventStore::ingest(&state, legacy).unwrap().is_none());
    }

    if readonly.is_none() {
        let (file, contents) = match expected {
            Expected::Card => ("Settings.vue", r#"<label><input type="checkbox"><span>显示行号</span></label>"#),
            Expected::Manual => ("tests/export.rs", "#[test] fn exports_the_selected_row() { assert_eq!([1].len(), 1); }"),
        };
        let file = Path::new(&temp_repo).join(file);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, contents).unwrap();
    }
    append(&f.file, &finish(FIRST, 20));
    if readonly.is_none() {
        // Deny access to this synthetic journal until the real store has
        // rejected the ending. Its opener must survive the blocked poll.
        use std::os::windows::fs::OpenOptionsExt;
        let path = state.project_dir(&f.repo).join("events.log");
        let busy = fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
        f.watcher.dispatch(&f.home, NOW + 21, |batch| deliver(&state, batch));
        assert_eq!(kinds(&f.watcher.pending), ["turn.ended"]);
        {
            let core = state.core.lock();
            assert_eq!(core.events_ingested, 1);
            assert_eq!(core.projects[&key].openings.len(), 1);
            assert_eq!(core.codex.phase, Phase::Unavailable);
            assert_eq!(core.codex_pending, 1);
        }
        drop(busy);
        f.watcher.dispatch(&f.home, NOW + 22, |batch| deliver(&state, batch));
        assert!(f.watcher.pending.is_empty());
        assert_eq!(crate::state::stats_info(app.state()).codex_pending, 0);
        assert_eq!(state.core.lock().events_ingested, 2);
        assert_eq!(fs::read_to_string(path).unwrap().lines().count(), 2);
    }
    f.watcher.dispatch(&f.home, NOW + 23, |batch| deliver(&state, batch));
    tauri::async_runtime::block_on(async {
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                {
                    let core = state.core.lock();
                    if !core.queue.is_empty() || expected == Expected::Manual && last_check(&core) == Some("noFinding") {
                        break;
                    }
                    // A completed inspection with no eligible finding will
                    // never enqueue a card. Report the cause without file names.
                    if let Some(status @ ("clean" | "noFinding" | "gitError" | "unchanged")) = last_check(&core) {
                        let changes = &core.projects[&key].work_units.back().unwrap().change_set;
                        panic!(
                            "expected a deliverable working-tree change, status={status} files={} formatting_only={}",
                            changes.files.len(),
                            changes.formatting_only
                        );
                    }
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for a card, status={:?}", last_check(&state.core.lock())));
    });
    let stats = crate::state::stats_info(app.state());
    assert_eq!(stats.codex.phase, Phase::Ended);
    if expected == Expected::Manual {
        assert_eq!(stats.codex_check, Some("noFinding"));
        let changes = {
            let core = state.core.lock();
            let project = &core.projects[&key];
            assert_eq!(project.work_units.len(), 1);
            assert!(project.insights.is_empty());
            project.work_units[0].change_set.clone()
        };
        assert!(!changes.files.is_empty() && changes.collection_error.is_none());
        assert!(changes.complete_review().unwrap().page.items.is_empty());
        let preview = tauri::async_runtime::block_on(review::inspect(&f.repo, &changes, None, true)).unwrap().page;
        assert!(!preview.items.is_empty());
        assert!(preview.items.iter().all(|i| !i.sources.is_empty() && matches!(i.kind, review::Kind::Test | review::Kind::Interface)));
        assert!(cards.try_recv().is_err());
        assert!(crate::queue::queue_listen(app.state()).is_empty());
        assert!(state.core.lock().history.is_empty());
        eprintln!("sessions=2 projects=1 files={} preview_items={} evidence_cards=0", changes.files.len(), preview.items.len());
        return;
    }
    assert_eq!(stats.codex_check, Some("delivered"));
    cards.recv_timeout(Duration::from_secs(1)).expect("new card must reach Tauri listeners");
    assert_eq!(stats.events_ingested, 2);
    let project_dir = state.project_dir(&f.repo);
    {
        let core = state.core.lock();
        assert_eq!(core.projects.len(), 1);
        assert_eq!(core.projects[&key].work_units.len(), 1);
        assert_eq!(core.queue.len(), 1);
        let card = &core.queue[0];
        assert!(card.insight.is_some());
        let review = card.review.as_ref().unwrap();
        assert!(!review.items.is_empty());
        assert_eq!(card.options, ["已读"]);
        assert!(
            review
                .items
                .iter()
                .all(|i| !i.sources.is_empty() && !i.check.is_empty() && !i.impact.is_empty() && !i.title.contains("项目级选择"))
        );
        assert_eq!(card.project_path, f.repo);
        if readonly.is_none() {
            assert!(card.ref_files.iter().any(|file| file == "Settings.vue"));
            assert!(review.items[0].title.contains("显示行号"));
        } else {
            let changes = &core.projects[&key].work_units[0].change_set;
            for item in &review.items {
                eprintln!("finding={:?} references={}", item.kind, item.sources.len());
            }
            assert!(changes.collection_error.is_none());
            assert!(!changes.files.is_empty() && !card.ref_files.is_empty());
            eprintln!("sessions=2 projects=1 files={} evidence_cards=1", changes.files.len());
        }
    }
    for path in ["events.log", "cognition.json"] {
        let text = fs::read_to_string(project_dir.join(path)).unwrap();
        assert!(!text.contains(TEXT) && !text.contains(SESSION) && !text.contains(other));
    }
    assert!(!project_dir.join("facts.json").exists());
    let card = crate::queue::queue_listen(app.state()).pop().unwrap();
    assert!(crate::queue::queue_dismiss(app.state(), card.id.clone()).is_err());
    crate::queue::queue_mark_read(app.state(), card.id.clone()).unwrap();
    assert!(crate::queue::queue_mark_read(app.state(), card.id).is_err());
    assert_eq!(crate::state::stats_info(app.state()).answers, 0);
    assert_eq!(state.core.lock().history.last().unwrap().status, "read");
    updates.recv_timeout(Duration::from_secs(1)).expect("consuming a card must refresh the queue");
    assert!(crate::queue::queue_listen(app.state()).is_empty());
    assert_eq!(crate::state::stats_info(app.state()).codex_check, Some("delivered"));
    // A fresh turn over the same dirty tree is not a second finding. Check
    // the new unit itself so a queue cooldown cannot mask a repeat.
    append(&f.file, &start(&f.repo, SECOND, 3000));
    deliver(&state, f.watcher.poll(&f.home, NOW + 3010));
    append(&f.file, &finish(SECOND, 5000));
    deliver(&state, f.watcher.poll(&f.home, NOW + 5010));
    tauri::async_runtime::block_on(async {
        tokio::time::timeout(Duration::from_secs(15), async {
            while state.core.lock().projects[&key].work_units.len() != 2 {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();
    });
    {
        let core = state.core.lock();
        let units = &core.projects[&key].work_units;
        let page = &units[1].change_set.review.as_ref().unwrap().page;
        assert_eq!(page.compared_to, Some(units[0].end_at));
        assert!(page.items.is_empty());
        assert!(core.queue.is_empty());
        assert_eq!(core.history.len(), 1);
        assert_eq!(core.projects[&key].insights.len(), 1);
    }
    assert_eq!(crate::state::stats_info(app.state()).codex_check, Some("unchanged"));
    eprintln!("repeat_turn=unchanged new_insights=0 extra_cards=0");
    // Disconnect while a poll is finishing. No event for this batch may enter.
    append(&f.file, &start(&f.repo, "00000000-bbbb-4ccc-8ddd-ffffffffffff", 6000));
    let batch = f.watcher.poll(&f.home, NOW + 6010);
    let stale = batch.events.first().unwrap().clone();
    let stale_link = batch.connection;
    {
        let mut core = state.core.lock();
        let current = core.settings.clone();
        let mut away = current.clone();
        away.codex_project = None;
        apply_settings(&mut core, away);
        apply_settings(&mut core, current);
        assert_ne!(stale_link, core.connection);
    }
    deliver(&state, batch);
    assert!(EventStore::ingest_if_current(&state, stale.clone(), Some(stale_link)).unwrap().is_none());
    assert_eq!(state.core.lock().events_ingested, 4);
    // A fresh start is accepted. Its opener is discarded when switching
    // to a different checkout, even if the session ends while away.
    let current = state.core.lock().connection;
    assert!(EventStore::ingest_if_current(&state, stale.clone(), Some(current)).unwrap().is_some());
    // A partial poll cannot prove the session is gone. A complete poll
    // with no live session and no terminal event can retire the stale opener.
    let empty = |complete| Batch { project: &f.repo, connection: current, complete, ..Default::default() };
    deliver(&state, empty(false));
    assert_eq!(state.core.lock().projects[&key].openings.len(), 1);
    deliver(&state, empty(true));
    assert!(state.core.lock().projects[&key].openings.is_empty());
    let next = NormalizedEvent { id: "independent-start".into(), ..stale };
    assert!(EventStore::ingest_if_current(&state, next, Some(current)).unwrap().is_some());
    let mut core = state.core.lock();
    assert_eq!(core.projects[&key].openings.len(), 1);
    let mut away = core.settings.clone();
    away.codex_project = Some(other.into());
    apply_settings(&mut core, away);
    assert!(core.projects[&key].openings.is_empty());
}

#[test]
fn a_boundary_crossing_disconnection_cannot_use_the_commit_time_fallback() {
    let mut live = ProjectLive::default();
    let opening = NormalizedEvent { event_type: "turn.started".into(), emitter: EMITTER.into(), ts: 110, ..Default::default() };
    let end = NormalizedEvent { event_type: "turn.ended".into(), emitter: EMITTER.into(), ts: 115, ..Default::default() };
    let events = [opening, end.clone()];
    assert_eq!(review::Opening::close(&mut live, &end, &events, Some(111)), review::Start::Disconnected);
    assert_eq!(review::Opening::close(&mut live, &end, &events, Some(109)), review::Start::Missing);
}

#[test]
#[ignore = "Run only for a user-authorized local repository, session metadata and Git counts"]
fn live_project_metadata() {
    let project = std::env::var("KVBA_VERIFY_CODEX_PROJECT").unwrap();
    validate_project(&project).unwrap();
    let changes = tauri::async_runtime::block_on(crate::workunit::git::collect(&project));
    assert!(changes.collection_error.is_none(), "Git collection failed");
    eprintln!("Git collection succeeded, files={}", changes.files.len());
    let now = chrono::Utc::now().timestamp_millis();
    let mut observer = Observer::new(project, now);
    let show_all = std::env::var("KVBA_VERIFY_ALL_STATUS").as_deref() == Ok("1");
    observer.set_visibility(show_all, std::env::var("KVBA_VERIFY_SHOW_NAMES").as_deref() == Ok("1"));
    let home = sessions_path().unwrap();
    let batch = observer.poll(&home, now);
    let display_names = batch
        .activity
        .sessions
        .iter()
        .chain(&batch.activity.recent)
        .filter_map(|row| {
            let name = row.project_name.as_ref()?;
            assert!(!row.linked && !name.contains(['/', '\\', ':']));
            Some(name)
        })
        .count();
    eprintln!("other_basename_rows={display_names}");
    eprintln!("live_or_just_finished={} recent_closed={}", batch.activity.sessions.len(), batch.activity.recent.len());
    for session in &batch.activity.sessions {
        eprintln!(
            "linked={} phase={:?} age_sec={} started_sec_ago={}",
            session.linked,
            session.phase,
            now / 1000 - session.last_activity_at,
            now / 1000 - session.started_at
        );
    }
    eprintln!(
        "activity={:?} age_sec={:?} records={:?}",
        batch.activity.phase,
        batch.activity.last_activity_at.map(|t| now / 1000 - t),
        kinds(&batch.events)
    );
    assert_eq!(batch.activity.phase, Phase::Active);
    assert!(batch.events.iter().any(|e| e.event_type == "turn.started"));
    assert!(batch.events.iter().all(|e| e.excerpt.intent.is_empty() && e.excerpt.diff_head.is_empty() && e.excerpt.files.is_empty()));
}
