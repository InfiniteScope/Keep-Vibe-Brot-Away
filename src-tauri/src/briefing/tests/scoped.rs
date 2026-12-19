//! Replay normalized events without starting tools or opening a real user project.
use super::*;
use crate::events::ExecutionEvidence;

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
