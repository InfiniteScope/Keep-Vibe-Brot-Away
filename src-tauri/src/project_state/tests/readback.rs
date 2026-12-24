use super::*;

#[test]
fn previous_clients_version_queries_are_not_evidence_of_running_tests() {
    let mut s = snapshot();
    let mut execution = unit(1, 0);
    execution.tests[0].name = "node --test -v".into();
    execution.executions[0].command = "node --test -v".into();
    let mut legacy = unit(2, 0);
    legacy.tests[0].name = "$ node --test -v".into();
    legacy.executions.clear();
    let mut real = unit(3, 0);
    real.tests[0].name = "cargo test -v".into();
    real.executions[0].command = "cargo test -v".into();
    s.work_units.extend([execution, legacy, real]);
    let view = s.handoff(Period::Checkpoint, true, true, NOW + 4);
    assert_eq!(view["passed"].as_array().unwrap().len(), 1);
    assert_eq!(view["passed"][0]["label"], "Rust 测试");
    assert_eq!(s.work_units[0].tests[0].status, TestStatus::Passed, "preserve the original record");
}

#[test]
fn a_stored_summary_cannot_close_a_failure_against_its_own_evidence() {
    for (source, code) in [("transcript", Some(1)), ("unknown", Some(0)), ("adapter", None)] {
        let mut s = snapshot();
        let mut inconsistent = unit(2, 0);
        inconsistent.executions[0].result_source = source.into();
        inconsistent.executions[0].exit_code = code;
        s.work_units.extend([unit(1, 1), inconsistent]);
        let view = s.handoff(Period::Checkpoint, true, true, NOW + 3);
        assert_eq!(view["passed"], json!([]), "{source} {code:?}");
        assert_eq!(view["pending"].as_array().unwrap().len(), 1);
    }
}

const DAY: i64 = 86_400;

#[test]
fn monthly_comparison_uses_only_elapsed_samples_of_the_current_segment() {
    let mut s = snapshot();
    s.acknowledge(&VecDeque::from([s.point(NOW)]), 1, NOW).unwrap();
    let branch = |group| Inventory { branch: Some("b".repeat(24)), ..candidate(group) };
    assert!(s.project.timeline.adopt(branch(false), false));
    s.project.revision += 1;
    s.changed(NOW + 8 * DAY);
    apply(&mut s, branch(true), NOW + 12 * DAY);
    let restarted = tempfile::tempdir().unwrap();
    storage::persist(restarted.path(), &s, None).unwrap();
    let s = store::restore(restarted.path(), KEY).unwrap().unwrap();
    let m = s.handoff(Period::Month, true, true, NOW + 30 * DAY);
    assert_eq!(m["comparison"]["since"], NOW + 8 * DAY);
    assert_eq!(m["comparison"]["complete"], false);
    assert!(m["changes"].to_string().contains("群聊发送入口"));
    let ack = s.handoff(Period::Checkpoint, true, true, NOW + 30 * DAY);
    assert!(ack["comparison"]["since"].is_null());
    assert!(ack["comparison"]["label"].as_str().unwrap().contains("不连续"));
    assert_eq!(ack["acknowledgedVersion"], 1);
}

#[test]
fn a_clock_rollback_does_not_select_a_future_monthly_baseline() {
    let s = snapshot();
    let view = s.handoff(Period::Month, true, true, NOW - 1);
    assert!(view["comparison"]["since"].is_null());
    assert_eq!(view["changes"], json!([]));
}

#[test]
fn project_constraint_tracks_documented_outcomes_without_tracking_unrelated_file_edits() {
    let inventory = |output: &str, content: &str| {
        let mut i = candidate(false);
        let mut cap = i.capabilities.remove("qq-private").unwrap();
        cap.id = "flow-notify".into();
        cap.output = output.into();
        i.capabilities.insert(cap.id.clone(), cap);
        i.files.insert("src/qq.rs".into(), review::fingerprint(content));
        i
    };
    let mut s = CognitionSnapshot::new(KEY, vec![], vec![]);
    apply(&mut s, inventory("本人可见", "a"), NOW);
    let constraint = Entry { capability_id: None, ..entry(Kind::Constraint, "仅限私聊") };
    s.decide(constraint, NOW + 1).unwrap();
    apply(&mut s, inventory("本人可见", "b"), NOW + 2);
    assert!(s.issues().is_empty());
    apply(&mut s, inventory("允许群聊", "c"), NOW + 3);
    let issue = s.issues().pop().expect("the documented outcome changed");
    s.decide(Entry { subject: Some(issue.id), capability_id: None, ..entry(Kind::Accept, "") }, NOW + 4).unwrap();
    assert!(s.issues()[0].accepted);
    apply(&mut s, inventory("公开广播", "d"), NOW + 5);
    assert!(!s.issues()[0].accepted);
}

#[test]
fn accepting_an_unreadable_constraint_does_not_clear_the_next_observed_change() {
    let mut s = snapshot();
    s.decide(entry(Kind::Constraint, "仅限好友私聊"), NOW + 1).unwrap();
    apply(&mut s, candidate(true), NOW + 2);
    s.project.timeline.incomplete = true;
    s.project.revision += 1;
    s.changed(NOW + 3);
    let issue = s.issues().pop().unwrap();
    s.decide(Entry { subject: Some(issue.id), capability_id: None, ..entry(Kind::Accept, "") }, NOW + 4).unwrap();
    assert!(s.issues()[0].accepted);
    apply(&mut s, candidate(true), NOW + 5);
    assert!(!s.issues()[0].accepted);
    assert!(s.project.valid(KEY));
}
