use super::*;

#[test]
fn matching_commands_keep_their_own_directory_in_the_local_handoff() {
    let mut s = snapshot();
    let mut other = unit(2, 0);
    other.executions[0].cwd = r"C:\local\desktop\".into();
    s.work_units.extend([unit(1, 1), other]);
    for linked in [true, false] {
        let (view, point) = s.project_view(Period::Checkpoint, linked, true, NOW + 3);
        let failure = &view["pending"][0]["evidence"][0];
        assert_eq!(failure["kind"], "execution");
        assert_eq!(failure["label"], "npm 测试 · 目录 …/web");
        let pass = &view["passed"][0];
        assert_eq!(pass["scope"], "目录 …/desktop");
        assert_eq!(pass["limit"], "仅记录该命令成功退出，未核对用例范围。");
        assert_eq!(pass["stale"], !linked);
        let detail = pass["detail"].as_str().unwrap();
        assert!(detail.starts_with("目录 …/desktop。收口时的提交为 aaaaaaaa。仅记录该命令成功退出，未核对用例范围。"));
        assert_eq!(detail.contains("需重新核对"), !linked);
        let wire = view.to_string();
        for private in ["C:/local", r"C:\\local", "npm test", "--filter", "内网原文", "不可外发的原始目标"] {
            assert!(!wire.contains(private), "{private}");
        }
        assert!(!serde_json::to_string(&point).unwrap().contains("目录 …/"));
    }
}

#[test]
fn private_and_retired_directories_use_the_same_safe_summary_as_the_detail() {
    let mut s = snapshot();
    let mut record = unit(1, 0);
    record.executions[0].cwd = "C:/local/.kvba".into();
    s.work_units.push(record);
    let pass = &s.handoff(Period::Checkpoint, true, true, NOW + 2)["passed"][0];
    assert_eq!(pass["scope"], "已保留执行范围摘要");
    assert!(!pass.to_string().contains(".kvba"));
    s.project.retire(&s.work_units.remove(0));
    let pass = &s.handoff(Period::Checkpoint, true, true, NOW + 3)["passed"][0];
    assert_eq!(pass["scope"], "已保留范围摘要，原回合已移出近期记录");
    assert!(pass["detail"].as_str().unwrap().starts_with(pass["scope"].as_str().unwrap()));
}

#[test]
fn test_compilation_and_builds_carry_their_own_limits_even_when_scope_is_missing() {
    for (cmd, label, limit) in [
        ("cargo test --no-run", "Rust 测试编译", "只编译了测试，未执行用例。"),
        ("cargo build", "Rust 构建", "不能用这条结果证明功能验收通过。"),
    ] {
        let mut s = snapshot();
        let mut record = unit(1, 0);
        record.tests[0].name = cmd.into();
        record.executions[0].command = cmd.into();
        record.executions[0].cwd.clear();
        s.work_units.push(record);
        let view = s.handoff(Period::Checkpoint, true, true, NOW + 2);
        let pass = &view["passed"][0];
        assert_eq!(pass["label"], label);
        assert_eq!(pass["scope"], "执行目录未核实");
        assert_eq!(pass["limit"], limit);
        assert_eq!(pass["stale"], true);
        assert!(pass["detail"].as_str().unwrap().contains(limit));
        assert!(!view.to_string().contains(cmd));
    }
}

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
    let first = s.handoff(Period::Checkpoint, true, true, NOW);
    assert!(first["comparison"]["label"].as_str().unwrap().contains("标记已读"));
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
    assert!(ack["comparison"]["label"].as_str().unwrap().contains("标记已读"));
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
