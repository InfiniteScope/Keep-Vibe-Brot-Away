//! Replay normalized events without starting tools or opening a real user project.
use super::*;
use crate::events::ExecutionEvidence;

// Captured from kvba-adapters 571b51a, using a synthetic transcript and clock.
// Replay the wire bytes, including the millisecond envelope and second-level
// execution times. No adapter checkout or command execution is required.
#[test]
fn migrated_qoder_events_close_only_the_retried_directory() {
    let key = project_key("C:/repo");
    let mut live = ProjectLive::default();
    let mut rounds = 0;
    for line in include_str!("../../../../tests/fixtures/qoder-v1.jsonl").lines() {
        let event = serde_json::from_str::<NormalizedEvent>(line).unwrap().sanitize().unwrap();
        assert_eq!(event.schema, SCHEMA);
        assert_eq!(event.emitter, "qoder-hook");
        assert_eq!(project_key(&event.project_path), key);
        live.events.push_back(event.clone());
        if !workunit::is_completion_boundary(&event) {
            continue;
        }
        let unit = workunit::aggregate_at_boundary(&live.events, &event.id).unwrap().work_unit;
        assert_eq!(unit.executions.len(), 1);
        assert_eq!(unit.executions[0].ended_at + 1, event.ts);
        assert!(live.record(&unit, &[]));
        rounds += 1;
        let snapshot = live.snapshot(&key);
        assert_eq!(snapshot.unresolved().groups.len(), usize::from(rounds < 3));
        let mut book = Book::new(&key);
        book.items = model::rebuild(&snapshot, &[], None);
        book.mobile = super::super::mobile::build(&snapshot, &book.items);
        let at = Time::from_timestamp(event.ts + workunit::QUIET + 1, 0).unwrap();
        let xml = Project::default().plan(&book, at).xml("示例");
        assert!(xml.contains(if rounds < 3 { "待确认" } else { "已复查" }), "round {rounds}");
        for raw in ["C:/repo", "qa-qoder", "npm test", "transcript.jsonl", "Synthetic"] {
            assert!(!xml.contains(raw));
        }
    }
    assert_eq!(rounds, 3);
}

fn turn(n: i64, runs: &[(&str, &str, i32)]) -> WorkUnit {
    let when = WHEN + n * 3600;
    let end = NormalizedEvent {
        schema: SCHEMA.into(),
        id: format!("end-{n}"),
        project_path: "C:/repo".into(),
        emitter: "qoder-hook".into(),
        event_type: "turn.ended".into(),
        ts: when,
        session_id: "same-session".into(),
        ..Default::default()
    };
    let mut events = VecDeque::new();
    for (i, &(cwd, command, exit)) in runs.iter().enumerate() {
        let tool = NormalizedEvent {
            id: format!("tool-{n}-{i}"),
            ts: when - 1,
            event_type: "tool.completed".into(),
            tool_name: "bash".into(),
            execution: Some(ExecutionEvidence {
                id: format!("execution-{n}-{i}"),
                command: command.into(),
                cwd: cwd.into(),
                result_source: "adapter".into(),
                exit_code: Some(exit),
                ..Default::default()
            }),
            ..end.clone()
        };
        events.push_back(tool.sanitize().unwrap());
    }
    events.push_back(end.clone().sanitize().unwrap());
    let mut unit = workunit::aggregate_at_boundary(&events, &end.id).unwrap().work_unit;
    unit.project_id = format!("proj_{KEY}");
    unit.change_set.scope = ChangeScope::WorktreeAtTurnEnd;
    unit.change_set.files.push(FileChange { path: "src/example.ts".into(), additions: 1, ..Default::default() });
    unit
}

fn selected(units: Vec<WorkUnit>) -> String {
    let dir = tempfile::tempdir().unwrap();
    let p = project_for(&Briefings::default(), &dir, &snap(units));
    let xml = p.plan(&p.view().unwrap(), Time::from_timestamp(WHEN + 86400, 0).unwrap()).xml("示例");
    for word in ["C:/repo", "private_web", "npm test", "--token", "desktop"] {
        assert!(!xml.contains(word), "leaked {word}");
    }
    xml
}

const WEB: &str = "C:/repo/private_web";
const DESKTOP: &str = "C:/repo/desktop";

#[test]
fn same_second_fallback_and_bounded_ids_do_not_hide_distinct_executions() {
    use crate::events::content_fingerprint;
    let make = |cwd: &str, code: i32, session: &str, id: &str| {
        NormalizedEvent {
            schema: SCHEMA.into(),
            project_path: "C:/repo".into(),
            emitter: "qoder-hook".into(),
            event_type: "tool.completed".into(),
            tool_name: "bash".into(),
            ts: WHEN,
            session_id: session.into(),
            execution: Some(ExecutionEvidence {
                id: id.into(),
                command: "npm test".into(),
                cwd: cwd.into(),
                result_source: "adapter".into(),
                exit_code: Some(code),
                ..Default::default()
            }),
            ..Default::default()
        }
        .sanitize()
        .unwrap()
    };
    let first = make(WEB, 1, "run", "");
    let second = make(DESKTOP, 0, "run", "");
    assert_eq!(content_fingerprint(&first), content_fingerprint(&make(WEB, 1, "run", "")));
    for distinct in [&second, &make(WEB, 0, "run", ""), &make(DESKTOP, 1, "run", "")] {
        assert_ne!(first.id, distinct.id);
        assert_ne!(content_fingerprint(&first), content_fingerprint(distinct));
    }
    let end = NormalizedEvent { id: "end".into(), event_type: "turn.ended".into(), execution: None, ..first.clone() };
    let sequence = VecDeque::from([first, second, end]);
    let unit = workunit::aggregate_at_boundary(&sequence, "end").unwrap().work_unit;
    assert_eq!(unit.checks().count(), 2);
    let (a, b) = ("用".repeat(100) + "a", "用".repeat(100) + "b");
    let left = make(WEB, 1, &a, &a);
    assert!(left.session_id.chars().count() <= 96 && left.execution.as_ref().unwrap().id.chars().count() <= 96);
    assert_ne!(left.session_id, make(WEB, 0, &b, &a).session_id);
    assert_ne!(left.execution.as_ref().unwrap().id, make(WEB, 0, &a, &b).execution.unwrap().id);
    assert_eq!(left.clone().sanitize().unwrap().id, left.id);
}

fn pending_xml(s: &CognitionSnapshot) -> String {
    let mut book = Book::new(KEY);
    book.items = model::rebuild(s, &[], None);
    book.mobile = super::super::mobile::build(s, &book.items);
    let mut selected = Project::default().plan(&book, Time::from_timestamp(WHEN + 31 * 86400, 0).unwrap());
    selected.ready.retain(|e| e.urgent());
    selected.xml("示例")
}

#[test]
fn local_decisions_and_execution_details_never_enter_channel_views() {
    use crate::project_state::{
        capability::Inventory,
        decisions::{Decision, Entry, Kind},
    };
    let mut failure = turn(1, &[(WEB, "npm test --token abc", 1)]);
    failure.executions[0].output_excerpt = "execution-canary".into();
    failure.goal = "intent-canary".into();
    let mut snapshot = snap(vec![failure]);
    snapshot.project.timeline.decisions.push(Decision {
        id: "decision-0123456789abcdef01234567".into(),
        entry: Entry {
            kind: Kind::Decision,
            text: "decision-canary".into(),
            reason: "reason-canary".into(),
            cost: "cost-canary".into(),
            capability_id: None,
            subject: None,
            supersedes: None,
        },
        at: WHEN,
        version: snapshot.project.revision,
        segment: 0,
        basis: None,
    });
    snapshot.project.timeline.inventory =
        Some(Inventory { name: "inventory-canary".into(), purpose: "purpose-canary".into(), ..Default::default() });
    let dir = tempfile::tempdir().unwrap();
    let service = Briefings::default();
    for compact in [false, true] {
        if compact {
            snapshot.project.retire(&snapshot.work_units.remove(0));
            snapshot.snapshot_id = uuid::Uuid::new_v4().to_string();
        }
        let project = project_for(&service, &dir, &snapshot);
        let book = project.view().unwrap();
        assert!(book.rss.is_none() && book.pages.is_none() && book.qq.is_none() && book.vault.is_none());
        let at = Time::from_timestamp(WHEN + 4000, 0).unwrap();
        let identity = qq::Identity::desktop();
        let mut session = qq::Session::confirm(KEY, identity.clone()).unwrap();
        let selected = project.plan(&book, at).xml("读者");
        let full = rss::xml("读者", &rss::recent(&book.items, false));
        let notes = book.visible().map(|i| vault::markdown("读者", i, None)).join("\n");
        let directory = session.reply(&identity, &book, "最近简报", at).unwrap();
        let detail = session.reply(&identity, &book, "详情1", at).unwrap();
        assert!(selected.contains("npm 测试失败") && full.contains("失败") && notes.contains("失败") && detail.contains("失败"));
        let mut outsider = identity.clone();
        outsider.sender = "other-reader".into();
        assert!(session.reply(&outsider, &book, "详情1", at).is_none());
        assert!(session.reply(&identity, &Book::new("abcdef0123456789"), "详情1", at).is_none());
        let stored = serde_json::to_string(&*book).unwrap();
        for channel in [selected, full, notes, directory, detail, stored] {
            for forbidden in ["-canary", WEB, "example.ts", "npm test", "--token", "same-session", "tool-1-0"] {
                assert!(!channel.contains(forbidden), "leaked {forbidden} after compaction={compact}");
            }
        }
    }
}

#[test]
fn compacted_quiet_recoveries_are_bounded_and_cannot_reopen_a_failure() {
    let mut s = snap(vec![]);
    for i in 0..150 {
        for status in [1, 0] {
            let mut u = turn(2 * i + 2 - i64::from(status), &[(WEB, "npm test", status)]);
            u.session_id = format!("job-{i}");
            s.project.retire(&u);
        }
    }
    assert!(s.project.valid(KEY));
    assert!(s.project.checks.digests.len() <= 128);
    assert_eq!(s.project.checks.passed.len(), 128);
    assert!(s.unresolved().groups.is_empty());
    assert!(!pending_xml(&s).contains("<item>"));
}

#[test]
fn tied_timestamps_do_not_reorder_mobile_editions_on_compaction() {
    let units = (1..=9)
        .map(|i| {
            let mut u = turn(i, &[(WEB, "npm test", 1)]);
            u.session_id = format!("job-{i}");
            u.start_at = WHEN;
            u.end_at = WHEN + 1;
            u
        })
        .collect();
    let mut s = snap(units);
    let xml = pending_xml(&s);
    while !s.work_units.is_empty() {
        s.project.retire(&s.work_units.remove(0));
        assert_eq!(short_id(pending_xml(&s), 32), short_id(&xml, 32));
    }
}

#[test]
fn other_sessions_cannot_cut_short_a_quiet_recovery_when_both_turns_retire() {
    let mut live = ProjectLive::default();
    let mut original = None;
    let service = Briefings::default();
    let dir = tempfile::tempdir().unwrap();
    let project = service.project(KEY, dir.path().to_owned()).unwrap();
    for n in 1..=102 {
        let runs: &[(&str, &str, i32)] = match n {
            1 => &[(WEB, "npm test", 1)],
            2 => &[(WEB, "npm test", 0)],
            _ => &[],
        };
        let mut u = turn(n, runs);
        u.start_at = WHEN + n;
        u.end_at = u.start_at;
        if n > 2 {
            u.session_id = "other".into();
        }
        assert!(live.record(&u, &[]));
        if ![2, 101, 102].contains(&n) {
            continue;
        }
        let s = live.snapshot(KEY);
        assert!(s.unresolved().groups.is_empty());
        let mut book = Book::new(KEY);
        book.items = model::rebuild(&s, &[], None);
        book.mobile = super::super::mobile::build(&s, &book.items);
        let due = Time::from_timestamp(WHEN + 2 + workunit::QUIET, 0).unwrap();
        let early = project.plan(&book, Time::from_timestamp(WHEN + 103, 0).unwrap());
        let ready = project.plan(&book, due);
        assert_eq!(early.next, Some(due), "turn {n}");
        let before = early.xml("示例");
        let after = ready.xml("示例");
        assert!(before.contains("待确认") && after.contains("已复查"));
        let both = (short_id(before, 32), short_id(after, 32));
        assert_eq!(&both, original.get_or_insert_with(|| both.clone()), "turn {n}");
        if n == 102 {
            service.activity(KEY, &turn(2, &[]).activity_key(), WHEN + 103, WHEN + 103);
            let extended = project.plan(&book, due);
            let later = Time::from_timestamp(WHEN + 103 + workunit::QUIET, 0).unwrap();
            assert_eq!(extended.next, Some(later));
            assert_eq!(short_id(extended.xml("示例"), 32), both.0);
            assert_eq!(short_id(project.plan(&book, later).xml("示例"), 32), both.1);
        }
    }
}

#[test]
fn a_busy_foreign_session_cannot_drop_a_recovery_held_by_a_new_tool_event() {
    let dir = tempfile::tempdir().unwrap();
    let session = turn(1, &[]).activity_key();
    let mut live = ProjectLive::default();
    let mut expected = None;
    let at = |delta| Time::from_timestamp(WHEN + delta, 0).unwrap();
    // A tool event arrives before the original deadline. More than one
    // window of unrelated turns then finishes before the extended deadline.
    for n in 1..=103 {
        let runs: &[(&str, &str, i32)] = match n {
            1 => &[(WEB, "npm test", 1)],
            2 => &[(WEB, "npm test", 0)],
            _ => &[],
        };
        let mut u = turn(n, runs);
        if n > 2 {
            u.session_id = "busy".into();
        }
        u.start_at = WHEN + if n <= 2 { n } else { n + 900 };
        u.end_at = u.start_at;
        assert!(live.record(&u, &[]));
        if ![2, 102, 103].contains(&n) {
            continue;
        }
        let s = live.snapshot(KEY);
        let service = Briefings::default();
        let p = service.project(KEY, dir.path().join(KEY)).unwrap();
        service.activity(KEY, &session, WHEN + 800, WHEN + 800);
        cognition_store::save(&p.directory, KEY, &s).unwrap();
        p.refresh().unwrap();
        let book = p.view().unwrap();
        assert!(s.unresolved().groups.is_empty());
        let early = p.plan(&book, at(1100));
        assert_eq!(early.next, Some(at(1700)), "turn {n}");
        let ready = p.plan(&book, at(1700));
        let (before, after) = (early.xml("示例"), ready.xml("示例"));
        assert!(before.contains("待确认") && after.contains("已复查"));
        let pair = (short_id(before, 32), short_id(after, 32));
        assert_eq!(&pair, expected.get_or_insert_with(|| pair.clone()), "turn {n}");
    }
}

#[test]
fn archived_v2_keys_match_only_the_same_execution_scope_after_upgrade() {
    const ROOT: &str = "/project/private_web";
    let failure = turn(1, &[(ROOT, "npm test", 1)]);
    let current = *failure.scoped_checks().first_key_value().unwrap().0;
    let mut s = snap(vec![]);
    s.project.retire(&failure);
    let mut history = serde_json::to_value(&s.project.checks).unwrap();
    // The 773583b ledger stored only the canonical id and command class.
    // Its id already bound the scope tag, directory and exact command.
    let key = json!({"id":[211,76,10,114,211,248,182,243,168,254,82,55,59,89,188,123],"class":"npm"});
    history["groups"][0]["open"][0]["key"] = key.clone();
    history["groups"][0]["original"][0] = key;
    s.project.checks = serde_json::from_value(history).unwrap();
    let old = s.project.checks.groups[0].open[0].key;
    assert!(!old.scoped && current.scoped);
    assert_eq!(old, current);
    assert_eq!(old.comparison_id("shared"), current.comparison_id("shared"));
    assert_eq!(BTreeSet::from([old, current]).len(), 1);
    assert_eq!(std::collections::HashSet::from([old, current]).len(), 1);
    let mut no_directory = turn(2, &[(ROOT, "npm test", 0)]);
    no_directory.executions.clear();
    s.work_units.extend([no_directory, turn(3, &[("", "npm test", 0)]), turn(4, &[(DESKTOP, "npm test", 0)])]);
    assert_eq!(s.unresolved().groups.len(), 1);
    assert!(pending_xml(&s).contains("待确认"));
    s.work_units.push(turn(5, &[(ROOT, "npm test", 0)]));
    assert!(s.unresolved().groups.is_empty());
    assert!(s.unresolved().passed.iter().any(|p| p.key == old && p.key.scoped));
    assert!(!pending_xml(&s).contains("待确认"));
}

#[test]
fn upgrading_v1_recovers_per_execution_scopes_and_only_matching_runs_close_the_failure() {
    let a = turn(1, &[(WEB, "cargo test", 1), (DESKTOP, "cargo test", 0)]);
    let mut unknown = turn(2, &[(WEB, "cargo test", 0)]);
    unknown.tests[0].status = TestStatus::Unknown;
    unknown.executions[0].exit_code = None;
    let compile = turn(3, &[(WEB, "cargo test --no-run", 0)]);
    let mut legacy = serde_json::to_value(snap(vec![a, unknown, compile])).unwrap();
    legacy["schemaVersion"] = json!(1);
    legacy.as_object_mut().unwrap().remove("project");
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(cognition_store::COGNITION_FILE), serde_json::to_vec(&legacy).unwrap()).unwrap();
    let mut s = cognition_store::restore(dir.path(), KEY).unwrap().unwrap();
    assert!(s.project.migrated && s.unresolved().groups.len() == 1);
    assert!(pending_xml(&s).contains("Rust 测试失败"));
    s.work_units.push(turn(4, &[(WEB, "cargo test", 0)]));
    assert!(s.unresolved().groups.is_empty());
    assert!(!pending_xml(&s).contains("待确认"));
}

#[test]
fn compaction_matches_full_replay_across_partial_retries_and_quiet_boundaries() {
    // 243 timelines with a no-check turn able to extend a recovery. The gap
    // at 1950 closes the previous digest before the next possible recurrence.
    for case in 0..243u32 {
        let mut units = vec![];
        for (i, at) in [0, 100, 300, 1050, 1950].into_iter().enumerate() {
            let mut attempts = vec![];
            let value = (case / 3u32.pow(i as u32)) % 3;
            if value < 2 {
                attempts.push((WEB, "npm test", value as i32));
            }
            if i == 0 || i == 2 {
                attempts.push((DESKTOP, "npm test", 1));
            }
            if i == 1 || i == 4 {
                attempts.push((DESKTOP, "npm test", 0));
            }
            let mut u = turn(i as i64 + 1, &attempts);
            u.end_at = WHEN + at;
            u.start_at = u.end_at;
            units.push(u);
        }
        let mut s = snap(units);
        let alerts = pending_xml(&s);
        let current = s.unresolved();
        for split in 1..=5 {
            let old = s.work_units.remove(0);
            s.project.retire(&old);
            assert!(s.project.valid(KEY), "case {case}, cut {split}");
            assert_eq!(s.unresolved(), current, "case {case}, cut {split}");
            assert_eq!(pending_xml(&s), alerts, "case {case}, cut {split}");
        }
    }
}

#[test]
fn legacy_commit_time_fallback_cannot_replace_an_observed_or_ambiguous_start() {
    use crate::workunit::review::{Kind, Start};
    let mut u = super::mobile::changed(42, WHEN + 60, Kind::Publish);
    let head = "a".repeat(40);
    u.agent = crate::codex::EMITTER.into();
    u.change_set.base_ref = Some(head.clone());
    u.change_set.files.clear();
    let mut page = std::mem::take(&mut u.change_set.review.as_mut().unwrap().page);
    page.committed = Some(serde_json::from_value(json!({"head":head,"at":u.end_at,"count":1})).unwrap());
    let recovered = BTreeMap::from([(u.id.clone(), page)]);
    assert_eq!(qq::questions(&snap(vec![u.clone()]), &recovered).len(), 1);
    for state in [Start::Shared, Start::Moved, Start::Disconnected, Start::Observed { head, dirty: false }] {
        u.change_set.review.as_mut().unwrap().start = Some(state.clone());
        assert!(qq::questions(&snap(vec![u.clone()]), &recovered).is_empty(), "fallback used for {state:?}");
    }
}

#[test]
fn a_retry_during_a_busy_round_cannot_renumber_the_original_open_alert_when_it_ages_out() {
    let mut live = ProjectLive::default();
    let mut original = None;
    for n in 1..=104 {
        let attempts: &[(&str, &str, i32)] = match n {
            1 | 3 => &[(WEB, "npm test", 1)],
            2 => &[(WEB, "npm test", 0)],
            _ => &[],
        };
        let mut u = turn(n, attempts);
        if n <= 3 {
            u.end_at = WHEN + n * 10;
            u.start_at = u.end_at - 1;
        }
        assert!(live.record(&u, &[]));
        if ![1, 3, 100, 101, 102, 103, 104].contains(&n) {
            continue;
        }
        let s = live.snapshot(KEY);
        assert!(s.project.valid(KEY));
        let s: CognitionSnapshot = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        let items = model::rebuild(&s, &[], None);
        let editions = super::super::mobile::build(&s, &items);
        let active = editions.iter().filter(|e| e.urgent()).collect_vec();
        assert_eq!(active.len(), 1, "turn {n}");
        assert_eq!(original.get_or_insert_with(|| active[0].id.clone()), &active[0].id, "turn {n}");
    }
}

#[test]
fn unresolved_checks_outlive_the_window_and_recheck_without_a_new_alert() {
    let dir = tempfile::tempdir().unwrap();
    let mut live = ProjectLive::default();
    let mut service = Briefings::default();
    let mut original = None;
    let now = Time::from_timestamp(WHEN + 31 * 86400, 0).unwrap();
    for n in 1..=204 {
        let runs: &[(&str, &str, i32)] = match n {
            1 => &[(WEB, "npm test", 1)],
            102 => &[(DESKTOP, "npm test", 0)],
            103 => &[(WEB, "npm test", 0)],
            _ => &[],
        };
        let mut u = turn(n, runs);
        u.change_set = ChangeSet::default();
        assert!(live.record(&u, &[]));
        if ![1, 100, 101, 102, 103, 204].contains(&n) {
            continue;
        }
        let snapshot = live.snapshot(KEY);
        assert!(snapshot.work_units.len() <= workunit::WORKUNIT_KEEP);
        let p = project_for(&service, &dir, &snapshot);
        let book = p.view().unwrap();
        let plan = p.plan(&book, now);
        if n == 101 {
            let archived = serde_json::to_string(&snapshot.project).unwrap();
            for word in [WEB, DESKTOP, "npm test", "same-session", "tool-1-0", "src/example"] {
                assert!(!archived.contains(word));
            }
            live = ProjectLive::default();
            let restored = cognition_store::restore(&dir.path().join(KEY), KEY).unwrap().unwrap();
            live.restore_snapshot(restored);
            service = Briefings::default();
            assert!(!live.record(&turn(1, &[(WEB, "npm test", 1)]), &[]));
            assert_eq!(live.project.revision, 101);
        }
        let active = plan.ready.iter().filter(|e| e.urgent()).collect_vec();
        if n < 103 {
            assert_eq!(active.len(), 1, "round {n}");
            assert_eq!(original.get_or_insert_with(|| active[0].id.clone()), &active[0].id);
            assert!(book.items.iter().any(|item| item.verification == Verification::Failed));
        } else {
            assert!(active.is_empty());
            if n == 103 {
                assert!(plan.ready.iter().any(|e| Some(&e.id) == original.as_ref() && e.category == "已复查"));
            }
        }
    }
}

#[test]
fn pending_survives_fifty_newer_digests_and_old_retransmissions() {
    let dir = tempfile::tempdir().unwrap();
    let mut live = ProjectLive::default();
    assert!(live.record(&turn(1, &[(WEB, "npm test", 1), (DESKTOP, "npm test", 2)]), &[]));
    assert!(live.record(&turn(2, &[(DESKTOP, "npm test", 0)]), &[]));
    for n in 3..110 {
        let u = super::mobile::changed(n as usize, WHEN + n * 3600, crate::workunit::review::Kind::Action);
        assert!(live.record(&u, &[]));
    }
    let snapshot = live.snapshot(KEY);
    assert_eq!(snapshot.project.checks.groups[0].open.len(), 1);
    assert_eq!(snapshot.project.checks.passed.len(), 1);
    let p = project_for(&Briefings::default(), &dir, &snapshot);
    let book = p.view().unwrap();
    let read = p.plan(&book, Time::from_timestamp(WHEN + 120 * 3600, 0).unwrap());
    assert_eq!(read.ready.len(), 50);
    assert_eq!(read.ready.iter().filter(|e| e.urgent()).count(), 1);
    assert!(read.xml("KVBA").contains("还有 1 项待复查"));
    // Replaying the original event after its successful recheck has retired
    // must not create a second failure.
    assert!(!live.record(&turn(1, &[(DESKTOP, "npm test", 1)]), &[]));
    assert!(live.record(&turn(112, &[(WEB, "npm test", 0)]), &[]));
    assert!(live.record(&turn(111, &[(WEB, "npm test", 1)]), &[]));
    assert!(live.snapshot(KEY).unresolved().groups.is_empty());
    let again = turn(113, &[(WEB, "npm test", 1)]);
    assert!(live.record(&again, &[]));
    assert!(!live.record(&again, &[]));
    let now = live.snapshot(KEY).unresolved();
    assert_eq!(now.groups.len(), 1);
    assert_eq!(now.groups[0].unit, again.id);
}

#[test]
fn same_turn_keeps_evidence_for_both_directories() {
    let u = turn(1, &[(WEB, "npm test", 1), (DESKTOP, "npm test", 0)]);
    assert_eq!(u.checks().count(), 2);
    let s = snap(vec![u.clone()]);
    assert!(s.insights.iter().any(|i| i.kind == InsightType::TestGap && i.evidence[0].reference == "tool-1-0"));
    assert!(model::rebuild(&s, &[], None).iter().any(|i| i.verification == Verification::Failed));
    let xml = selected(vec![u]);
    assert!(xml.contains("npm 测试失败") && !xml.contains("已复查"));
}

#[test]
fn only_an_equivalent_check_in_the_original_directory_closes_the_alert() {
    let failed = turn(1, &[(WEB, "npm test", 1)]);
    let mut old = turn(2, &[(WEB, "npm test", 0)]);
    old.executions.clear();
    for other in [turn(2, &[(DESKTOP, "npm test", 0)]), turn(2, &[("", "npm test", 0)]), old, turn(2, &[(WEB, "npm test --token xyz", 0)])] {
        let xml = selected(vec![failed.clone(), other]);
        assert!(xml.contains("待确认") && !xml.contains("复查通过"), "{xml}");
    }
    let rerun = vec![failed, turn(2, &[(DESKTOP, "npm test", 0)]), turn(3, &[("C:/repo/private_web/", "npm test", 0)])];
    let local = model::rebuild(&snap(rerun.clone()), &[], None);
    let original = local.iter().find(|i| i.verification == Verification::Failed).unwrap();
    assert!(original.rechecked && !original.pending());
    assert!(original.description().contains("复查通过"));
    let xml = selected(rerun);
    assert!(xml.contains("已复查") && !xml.contains("待确认"), "{xml}");
}

#[test]
fn unrelated_retry_does_not_clear_a_sibling_in_the_same_group() {
    let failed = turn(1, &[(WEB, "npm test", 1), (DESKTOP, "npm test", 2)]);
    let xml = selected(vec![failed.clone(), turn(2, &[(DESKTOP, "npm test", 0)])]);
    assert!(xml.contains("还有 1 项待复查") && xml.contains("原来有 2 项"), "{xml}");
    let xml = selected(vec![failed, turn(2, &[(DESKTOP, "npm test", 0)]), turn(3, &[(WEB, "npm test", 0)])]);
    assert!(xml.contains("原提醒中的 2 项检查已复查通过"), "{xml}");
}

#[test]
fn cropped_and_missing_execution_directories_are_not_same_scope() {
    for cwd in ["", &"a".repeat(520)] {
        let xml = selected(vec![turn(1, &[(cwd, "npm test", 1)]), turn(2, &[(cwd, "npm test", 0)])]);
        assert!(xml.contains("待确认") && !xml.contains("已复查"));
    }
}

// Boundary callbacks arrive hours apart. Actual executions can finish only
// seconds apart, in the opposite order or before an earlier turn closed.
fn timed_turn(n: i64, runs: &[(i64, i32)]) -> WorkUnit {
    let mut unit = turn(n, &runs.iter().map(|&(_, code)| (WEB, "npm test", code)).collect_vec());
    for (e, &(end, _)) in unit.executions.iter_mut().zip(runs) {
        e.ended_at = if end == 0 { 0 } else { WHEN + end };
        e.started_at = e.ended_at;
    }
    unit
}

#[test]
fn an_unclocked_callback_does_not_erase_a_known_completion_inside_the_turn() {
    for (code, status) in [(1, TestStatus::Failed), (0, TestStatus::Passed)] {
        for first in [code, 1 - code] {
            let u = timed_turn(1, &[(20, first), (0, code), (10, 1 - code)]);
            let result = u.check_outcomes().into_values().next().unwrap();
            assert_eq!(result.test.status, status);
            assert_eq!(result.test.evidence, u.executions[1].event_id);
            assert_eq!(result.ended_at, None);
            for at in [20, 21] {
                let later = timed_turn(1, &[(20, first), (0, code), (at, 1 - code)]);
                assert_eq!(later.checks().next().unwrap().evidence, later.executions[2].event_id);
            }
        }
    }
}

fn replay_after_unclocked_retry(code: i32) {
    let failed = code == 1;
    let runs = [(20, code), (30, code), (10, 1 - code)];
    // Every way of partitioning these callbacks into turns. The second
    // execution's start follows its end, so its own clock is unusable.
    for boundaries in [&[1, 2, 3][..], &[1, 3], &[2, 3], &[3]] {
        let mut begin = 0;
        let mut units = vec![];
        for &end in boundaries {
            let mut u = timed_turn(end as i64, &runs[begin..end]);
            if (begin..end).contains(&1) {
                u.executions[1 - begin].started_at = WHEN + 31;
            }
            units.push(u);
            begin = end;
        }
        let mut s = snap(units);
        for cut in 0..=boundaries.len() {
            let state = s.unresolved();
            assert_eq!(!state.groups.is_empty(), failed, "turns {boundaries:?}, cut {cut}");
            assert_eq!(state.passed.is_empty(), failed);
            assert_eq!(pending_xml(&s).contains("待确认"), failed);
            if failed {
                assert!(state.groups[0].open[0].ended_at.is_none());
                assert!(s.rechecked().is_empty());
            } else {
                assert!(state.passed[0].ended_at.is_none());
            }
            for at in [20, 21] {
                let mut after = s.clone();
                after.work_units.push(timed_turn(4, &[(at, 1 - code)]));
                assert_eq!(after.unresolved().groups.is_empty(), failed);
            }
            if !s.work_units.is_empty() {
                s.project.retire(&s.work_units.remove(0));
                s = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
                assert!(s.project.valid(KEY));
            }
        }
    }
}

#[test]
fn unclocked_failure_cannot_let_a_stale_pass_clear_the_alert() {
    replay_after_unclocked_retry(1);
}

#[test]
fn unclocked_success_cannot_let_a_stale_failure_reopen_the_alert() {
    replay_after_unclocked_retry(0);
}

#[test]
fn a_new_unclocked_result_still_counts_when_a_late_callback_shares_its_turn() {
    for code in [1, 0] {
        let mut s = snap(vec![timed_turn(1, &[(20, 1 - code)]), timed_turn(2, &[(0, code), (10, 1 - code)])]);
        let id = s.work_units[1].id.clone();
        for cut in 0..=2 {
            assert_eq!(s.unresolved().groups.is_empty(), code == 0);
            assert_eq!(pending_xml(&s).contains("待确认"), code == 1, "code {code}, cut {cut}");
            if cut < 2 {
                let items = model::rebuild(&s, &[], None);
                let item = items.iter().find(|i| i.source_refs.first() == Some(&id)).unwrap();
                assert_eq!(item.verification, if code == 1 { Verification::Failed } else { Verification::Passed });
                assert_eq!(item.pending(), code == 1);
                s.project.retire(&s.work_units.remove(0));
            }
        }
    }
}

#[test]
fn retained_completion_is_optional_and_cannot_be_a_second_or_future_clock() {
    for (code, path) in [(1, "/groups/0/open/0"), (0, "/passed/0")] {
        let mut s = snap(vec![]);
        s.project.retire(&timed_turn(1, &[(20, code)]));
        let second = timed_turn(2, &[(0, code)]);
        s.project.retire(&second);
        let mut raw = serde_json::to_value(&s.project.checks).unwrap();
        let callback = raw.pointer(path).unwrap();
        assert_eq!(callback["priorEnd"], WHEN + 20);
        assert!(callback.get("endedAt").is_none());
        for (field, time) in [("priorEnd", 0), ("priorEnd", second.end_at + 1), ("endedAt", WHEN + 30)] {
            let mut bad = raw.clone();
            bad.pointer_mut(path).unwrap()[field] = time.into();
            s.project.checks = serde_json::from_value(bad).unwrap();
            assert!(!s.project.valid(KEY));
        }
        // Older records did not remember the comparable execution. Neither
        // the turn boundary nor the current time can stand in for it.
        raw.pointer_mut(path).unwrap().as_object_mut().unwrap().remove("priorEnd");
        s.project.checks = serde_json::from_value(raw).unwrap();
        assert!(s.project.valid(KEY));
        s.work_units.push(timed_turn(3, &[(10, 1 - code)]));
        assert_eq!(s.unresolved().groups.is_empty(), code == 1);
    }
}

#[test]
fn execution_completion_orders_a_turn_without_reordering_the_raw_evidence() {
    for (runs, expected, index) in [
        ([(20, 1), (10, 0)], TestStatus::Failed, 0),
        ([(20, 0), (10, 1)], TestStatus::Passed, 0),
        ([(20, 1), (20, 0)], TestStatus::Passed, 1),
        ([(20, 0), (20, 1)], TestStatus::Failed, 1),
        ([(0, 1), (0, 0)], TestStatus::Passed, 1),
        ([(4000, 1), (20, 0)], TestStatus::Passed, 1),
    ] {
        let u = timed_turn(1, &runs);
        let before = u.clone();
        assert_eq!(u.checks().count(), 1);
        let check = u.checks().next().unwrap();
        assert_eq!(check.status, expected, "{runs:?}");
        assert_eq!(check.evidence, u.executions[index].event_id);
        assert_eq!(u, before);
        assert_eq!(u.tests.len(), 2);
        assert_eq!(u.executions.len(), 2);
        assert_eq!(selected(vec![u]).contains("待确认"), expected == TestStatus::Failed);
    }
    let mut reversed_clock = timed_turn(1, &[(20, 1), (10, 0)]);
    reversed_clock.executions[0].started_at = WHEN + 30;
    assert_eq!(reversed_clock.checks().next().unwrap().status, TestStatus::Passed);
}

#[test]
fn stale_success_never_rechecks_a_newer_failure_before_or_after_archival() {
    let failed = timed_turn(1, &[(20, 1)]);
    let stale = timed_turn(2, &[(10, 0)]);
    let mut s = snap(vec![failed.clone(), stale]);
    let local = model::rebuild(&s, &[], None);
    let item = local.iter().find(|i| i.verification == Verification::Failed).unwrap();
    assert!(item.pending() && !item.rechecked);
    for cut in 0..=2 {
        let state = s.unresolved();
        assert_eq!(state.groups.len(), 1, "cut {cut}");
        assert_eq!(state.groups[0].unit, failed.id);
        assert!(state.passed.is_empty());
        assert!(pending_xml(&s).contains("待确认"));
        for at in [20, 21] {
            // Neither a tie nor a genuine retry before the first callback
            // should be discarded because the turn ended much later.
            let mut after = s.clone();
            after.work_units.push(timed_turn(3, &[(at, 0)]));
            assert!(after.unresolved().groups.is_empty());
            assert!(!pending_xml(&after).contains("待确认"));
            if cut == 0 {
                assert!(after.rechecked().contains(failed.id.as_str()));
            }
        }
        if cut < 2 {
            s.project.retire(&s.work_units.remove(0));
            s = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
            assert!(s.project.valid(KEY));
        }
    }
}

#[test]
fn late_callbacks_cannot_replace_a_more_recent_success_or_reopen_it() {
    let passed = timed_turn(1, &[(20, 0)]);
    let mut s = snap(vec![passed.clone(), timed_turn(2, &[(10, 0)]), timed_turn(3, &[(15, 1)])]);
    for cut in 0..=3 {
        let state = s.unresolved();
        assert_eq!(state.passed.len(), 1, "cut {cut}");
        assert_eq!(state.passed[0].unit, passed.id);
        assert!(state.groups.is_empty());
        assert!(!pending_xml(&s).contains("待确认"));
        assert!(!model::rebuild(&s, &[], None).iter().any(|i| i.verification == Verification::Failed && i.pending()));
        let mut after = s.clone();
        after.work_units.push(timed_turn(4, &[(21, 1)]));
        assert_eq!(after.unresolved().groups.len(), 1);
        assert!(pending_xml(&after).contains("待确认"));
        if cut < 3 {
            s.project.retire(&s.work_units.remove(0));
            assert!(s.project.valid(KEY));
        }
    }
}

#[test]
fn emitter_fallback_is_not_a_cross_turn_check_identity() {
    let anonymous = |mut u: WorkUnit| {
        u.session_id = NormalizedEvent { emitter: u.agent.clone(), ..Default::default() }.session();
        u
    };
    let folded = anonymous(timed_turn(1, &[(10, 1), (20, 0)]));
    assert_eq!(folded.checks().count(), 1);
    assert_eq!(folded.checks().next().unwrap().status, TestStatus::Passed);
    let mut s = snap(vec![anonymous(timed_turn(2, &[(20, 1)])), anonymous(timed_turn(3, &[(30, 0)]))]);
    for _ in 0..=2 {
        assert_eq!(s.unresolved().groups.len(), 1);
        assert!(s.rechecked().is_empty());
        assert!(pending_xml(&s).contains("待确认"));
        if !s.work_units.is_empty() {
            s.project.retire(&s.work_units.remove(0));
        }
    }
}

#[test]
fn interleaved_directories_keep_their_individual_completion_clocks() {
    let both = |n, runs: &[(i64, i32)]| {
        let mut u = timed_turn(n, runs);
        u.executions[1].cwd = DESKTOP.into();
        u
    };
    let mut s = snap(vec![both(1, &[(20, 1), (30, 1)]), both(2, &[(25, 0), (10, 0)])]);
    let first_id = s.work_units[0].id.clone();
    let reminder = pending_xml(&s);
    assert!(reminder.contains("还有 1 项待复查"));
    for cut in 0..=2 {
        let state = s.unresolved();
        assert_eq!(state.groups.len(), 1);
        assert_eq!(state.groups[0].open.len(), 1);
        assert_eq!(state.groups[0].open[0].ended_at, Some(WHEN + 30));
        assert_eq!(state.passed.len(), 1);
        assert_eq!(state.passed[0].ended_at, Some(WHEN + 25));
        assert_eq!(pending_xml(&s), reminder);
        assert!(!s.rechecked().contains(first_id.as_str()));
        let mut fresh = s.clone();
        fresh.work_units.push(both(3, &[(23, 1), (31, 0)]));
        assert!(fresh.unresolved().groups.is_empty());
        assert!(!pending_xml(&fresh).contains("待确认"));
        if cut == 0 {
            assert!(fresh.rechecked().contains(first_id.as_str()));
        }
        if cut < 2 {
            s.project.retire(&s.work_units.remove(0));
            assert!(s.project.valid(KEY));
        }
    }
}

#[test]
fn an_archived_turn_boundary_is_not_a_substitute_for_an_execution_clock() {
    let mut s = snap(vec![]);
    s.project.retire(&timed_turn(1, &[(20, 1)]));
    let mut legacy = serde_json::to_value(&s.project.checks).unwrap();
    let attempt = legacy["groups"][0]["open"][0].as_object_mut().unwrap();
    assert!(attempt.remove("endedAt").is_some());
    s.project.checks = serde_json::from_value(legacy).unwrap();
    assert!(s.project.valid(KEY));
    assert!(s.project.checks.groups[0].open[0].ended_at.is_none());
    s.work_units.push(timed_turn(2, &[(21, 0)]));
    assert!(s.unresolved().groups.is_empty());
    assert!(!pending_xml(&s).contains("待确认"));
}

#[test]
fn a_full_success_summary_cannot_hide_a_live_execution_clock() {
    let mut batch = timed_turn(1, &[(20, 0); 129]);
    for (index, e) in batch.executions.iter_mut().enumerate() {
        e.cwd = format!("{WEB}/package-{index}");
    }
    let outcomes = batch.scoped_checks();
    assert_eq!(outcomes.len(), 129);
    let earliest = outcomes.first_key_value().unwrap().1;
    let mut stale = timed_turn(2, &[(10, 1)]);
    stale.executions[0].cwd = batch.executions.iter().find(|e| e.event_id == earliest.evidence).unwrap().cwd.clone();
    let s = snap(vec![batch, stale]);
    assert!(!pending_xml(&s).contains("待确认"));
    let history = s.unresolved();
    assert_eq!(history.passed.len(), 128);
    assert!(history.groups.is_empty());
}
