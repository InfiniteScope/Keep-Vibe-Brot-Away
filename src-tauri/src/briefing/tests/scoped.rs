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
    let xml = selected(vec![failed, turn(2, &[(DESKTOP, "npm test", 0)]), turn(3, &[("C:/repo/private_web/", "npm test", 0)])]);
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
