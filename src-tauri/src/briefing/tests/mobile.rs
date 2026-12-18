use super::*;
use crate::briefing::mobile::{Plan, build};
use crate::workunit::review::{Item, Kind, Review, Source};

fn at(s: i64) -> Time {
    Time::from_timestamp(s, 0).unwrap()
}

pub(in crate::briefing) fn changed(n: usize, end: i64, kind: Kind) -> WorkUnit {
    let path = if kind == Kind::Script { "package.json" } else { "private/ui/app.vue" };
    let mut u = unit(n, path);
    u.start_at = end - 1;
    u.end_at = end;
    let mut r = Review::default();
    r.page.items.push(Item {
        kind,
        title: SECRET.into(),
        impact: SECRET.into(),
        check: SECRET.into(),
        sources: vec![Source { path: path.into(), line: Some(7), detail: SECRET.into() }],
    });
    u.change_set.review = Some(r);
    u
}

fn source(u: &mut WorkUnit) -> &mut Source {
    &mut u.change_set.review.as_mut().unwrap().page.items[0].sources[0]
}

fn render(units: Vec<WorkUnit>, now: i64) -> String {
    let dir = tempfile::tempdir().unwrap();
    let p = project_for(&Briefings::default(), &dir, &snap(units));
    let xml = p.plan(&p.view().unwrap(), at(now)).xml("试读");
    for word in [SECRET, "private/", "cargo test", "package.json", "session", "wu_", "ins_"] {
        assert!(!xml.contains(word), "leaked {word}");
    }
    xml
}

#[test]
fn fifteen_minutes_from_last_activity_even_if_the_last_step_has_no_facts() {
    let mut noise = unit(3, "README.md");
    noise.end_at = WHEN + 880;
    noise.start_at = WHEN + 850;
    let changes = vec![noise, changed(2, WHEN + 200, Kind::Action), changed(1, WHEN, Kind::Display)];
    let dir = tempfile::tempdir().unwrap();
    let p = project_for(&Briefings::default(), &dir, &snap(changes));
    let book = p.view().unwrap();
    assert!(book.items.len() >= 3);
    let early = p.plan(&book, at(WHEN + 1779));
    assert!(early.ready.is_empty());
    assert_eq!(early.next, Some(at(WHEN + 1780)));
    let finished = p.plan(&book, at(WHEN + 1780));
    assert_eq!(finished.ready.len(), 1);
    assert_eq!(finished.next, None);
    let xml = finished.xml("试读");
    assert!(xml.contains("文件夹名") && xml.contains("练习") && xml.contains("进展汇总"));
    assert!(!xml.contains(SECRET) && !xml.contains("README"));
    p.refresh().unwrap();
    assert_eq!(p.plan(&p.view().unwrap(), at(WHEN + 9999)).xml("试读"), xml);
}

#[test]
fn a_two_item_headline_names_both_results_and_the_first_paragraph_adds_information() {
    let xml = render(vec![changed(1, WHEN, Kind::Action), changed(2, WHEN + 1, Kind::ReadingFilter)], WHEN + 901);
    assert!(xml.contains("<title>练习未作答也能看解析，学习记录可单独看</title>"));
    assert!(xml.contains("<description>遇到不会的题"));
    assert!(!xml.contains("另有"));
    assert!(xml.contains("打开一道新题") && xml.contains("打开阅读设置"));
}

#[test]
fn only_known_test_scenarios_can_contribute_their_specific_text() {
    let mut scenario = changed(1, WHEN, Kind::Scenario);
    scenario.change_set.review.as_mut().unwrap().page.items[0].title = "新增检查，确认写入失败时能否保留旧数据".into();
    let xml = render(vec![scenario], WHEN + 900);
    assert!(xml.contains("写入失败时能否保留旧数据"));
    assert!(xml.contains("是否运行成功") && !xml.contains("已通过"));
    let mut forged = changed(2, WHEN, Kind::Display);
    forged.change_set.review.as_mut().unwrap().page.items[0].kind = Kind::Script;
    source(&mut forged).detail = "移除 test 脚本".into();
    assert!(!render(vec![forged], WHEN + 990).contains("<item>"));
}

#[test]
fn sessions_have_independent_deadlines_and_gap_at_boundary_starts_new_round() {
    let a = changed(1, WHEN, Kind::Action);
    let b = changed(2, WHEN + 901, Kind::ReadingFilter);
    let mut c = changed(3, WHEN + 400, Kind::Display);
    c.session_id = "other".into();
    let units = vec![b, c, a];
    let first = render(units.clone(), WHEN + 900);
    assert_eq!(first.matches("<item>").count(), 1);
    assert!(first.contains("练习"));
    assert_eq!(render(units.clone(), WHEN + 1300).matches("<item>").count(), 2);
    assert_eq!(render(units, WHEN + 1801).matches("<item>").count(), 3);
}

#[test]
fn an_interruption_extends_a_digest_but_a_long_silent_turn_cannot_reissue_it() {
    let first = changed(1, WHEN, Kind::Action);
    let mut second = changed(2, WHEN + 1240, Kind::Display);
    second.active_since = Some(WHEN + 620);
    let pair = vec![first.clone(), second.clone()];
    assert_eq!(render(pair.clone(), WHEN + 2139).matches("<item>").count(), 0);
    assert_eq!(render(pair, WHEN + 2140).matches("<item>").count(), 1);
    second.start_at = WHEN + 100;
    second.active_since = Some(second.end_at);
    let issued = render(vec![first.clone()], WHEN + 1000);
    let pair = vec![first, second];
    assert_eq!(render(pair.clone(), WHEN + 2139), issued);
    let xml = render(pair, WHEN + 2140);
    assert_eq!(xml.matches("<item>").count(), 2);
    assert_eq!(xml.matches("练习未作答也能看解析</title>").count(), 1);
}

#[test]
fn pending_work_delays_only_its_own_summary() {
    let now = Utc::now().timestamp();
    let dir = tempfile::tempdir().unwrap();
    let service = Briefings::default();
    let p = project_for(&service, &dir, &snap(vec![changed(1, now - 800, Kind::Action)]));
    let book = p.view().unwrap();
    service.activity(KEY, "another", now, now);
    assert_eq!(p.plan(&book, at(now)).next, Some(at(now + 100)));
    service.activity(KEY, "session", now, now);
    assert_eq!(p.plan(&book, at(now)).next, Some(at(now + 900)));
    assert!(p.plan(&book, at(now + 899)).ready.is_empty());
    assert_eq!(p.plan(&book, at(now + 900)).ready.len(), 1);
}

#[test]
fn restart_replays_only_session_times_and_preserves_the_active_deadline() {
    let now = Utc::now().timestamp();
    let dir = tempfile::tempdir().unwrap();
    let initial = Briefings::default();
    let mut work = changed(1, now - 1300, Kind::Display);
    work.agent = "test".into();
    let p = project_for(&initial, &dir, &snap(vec![work]));
    let service = Arc::new(Briefings::default());
    let events = [now - 700, now - 200].map(|ts| NormalizedEvent {
        execution: None,
        schema: SCHEMA.into(),
        id: ts.to_string(),
        event_type: "turn.started".into(),
        session_id: "session".into(),
        ts,
        project_path: "private".into(),
        emitter: "test".into(),
        tool_name: "".into(),
        excerpt: Excerpt::default(),
    });
    service.schedule(KEY, p.directory.clone(), events.iter());
    let p = service.project(KEY, p.directory.clone()).unwrap();
    p.refresh().unwrap();
    let book = p.view().unwrap();
    assert_eq!(p.plan(&book, at(now)).next, Some(at(now + 700)));
    assert_eq!(p.plan(&book, at(now + 700)).ready.len(), 1);
    service.activity(KEY, &events[0].activity_key(), now + 701, now + 701);
    assert_eq!(p.plan(&book, at(now + 702)).ready.len(), 1);
}

#[test]
fn quiet_after_unknown_checks_or_only_paths_is_still_silent() {
    let mut bare = unit(1, "package.json");
    add_check(&mut bare, TestStatus::Unknown);
    let mut old = unit(2, "secret/login.rs");
    add_check(&mut old, TestStatus::Passed);
    let mut missing = changed(3, WHEN, Kind::Action);
    source(&mut missing).path = "unrelated.vue".into();
    let mut partial = changed(4, WHEN, Kind::ReadingFilter);
    partial.change_set.collection_error = Some(SECRET.into());
    let mut formatting = changed(5, WHEN, Kind::Display);
    formatting.change_set.formatting_only = true;
    let mut orphan = unit(6, "login.rs");
    add_check(&mut orphan, TestStatus::Failed);
    orphan.events.clear();
    let muted = vec![bare, old, missing, partial, formatting, orphan, changed(7, WHEN, Kind::Test), changed(8, WHEN, Kind::Version)];
    assert!(!render(muted, WHEN + 9999).contains("<item>"));
}

#[test]
fn publish_decision_is_immediate_only_with_specific_manifest_evidence() {
    let mut u = changed(1, WHEN, Kind::Script);
    u.change_set.review.as_mut().unwrap().page.items[0].kind = Kind::Publish;
    assert!(!render(vec![u.clone()], WHEN + 1200).contains("<item>"));
    source(&mut u).detail = "npm 的 private = true".into();
    let now = render(vec![u.clone()], WHEN);
    assert!(now.contains("还要禁止发布吗") && now.contains("待确认") && now.contains("合并前恢复"));
    assert_eq!(now, render(vec![u.clone()], WHEN + 2000));
    u.mode = WorkUnitMode::Learning;
    assert!(!render(vec![u], WHEN + 9999).contains("待确认"));
}

#[test]
fn only_removed_known_entries_raise_risk_or_request_a_choice() {
    let mut risk = changed(1, WHEN, Kind::Script);
    source(&mut risk).detail = "移除 test 脚本".into();
    let mut choice = changed(2, WHEN + 1, Kind::Script);
    source(&mut choice).detail = "移除 build 脚本".into();
    let mut added = changed(3, WHEN + 2, Kind::Script);
    source(&mut added).detail = "新增 lint 脚本".into();
    let mut fake = changed(4, WHEN + 3, Kind::Script);
    source(&mut fake).detail = format!("移除 test 脚本 {SECRET}");
    let units = vec![risk, choice, added, fake];
    let early = render(units.clone(), WHEN + 5);
    assert_eq!(early.matches("<item>").count(), 2);
    assert!(early.contains("检查入口 test 已移除") && early.contains("要保留旧入口吗"));
    assert!(early.contains("自动测试") && early.contains("目标用例确实执行"));
    assert!(early.contains("打包和部署") && early.contains("恢复它或更新发布流程"));
    assert!(!early.contains("lint"));
    let late = render(units, WHEN + 903);
    assert_eq!(late.matches("<item>").count(), 3);
    assert!(late.contains("新增了 lint 脚本"));
}

#[test]
fn script_restoration_is_batched_reuses_guid_and_does_not_claim_a_pass() {
    let step = |n, t, path: &str, verb: &str| {
        let mut u = changed(n, WHEN + t, Kind::Script);
        u.change_set.files[0].path = path.into();
        source(&mut u).path = path.into();
        source(&mut u).detail = format!("{verb} test 脚本");
        u
    };
    let old = step(1, 0, "package.json", "移除");
    let duplicate = step(2, 1200, "package.json", "移除");
    let other = step(3, 1260, "apps/lib/package.json", "新增");
    let restored = step(4, 1300, "package.json", "修改");
    let original = render(vec![old.clone()], WHEN + 1);
    let id = original.split_once("<guid").unwrap().1.split_once("</guid>").unwrap().0;
    let units = vec![old, duplicate, other, restored];
    assert_eq!(render(units.clone(), WHEN + 2199), original);
    let later = render(units, WHEN + 2200);
    assert_eq!(later.matches("<item>").count(), 2);
    assert!(later.contains("已恢复") && later.contains(id) && !later.contains("已通过"));
    assert!(!later.contains("待确认"));
}

#[test]
fn same_failure_is_single_immediate_even_with_a_correction_and_recovery_is_batched() {
    let mut first = unit(1, "login.rs");
    add_check(&mut first, TestStatus::Unknown);
    let dir = tempfile::tempdir().unwrap();
    let service = Briefings::default();
    let p = project_for(&service, &dir, &snap(vec![first.clone()]));
    first.tests[0].status = TestStatus::Failed;
    let mut retry = unit(2, "login.rs");
    add_check(&mut retry, TestStatus::Failed);
    let mut good = unit(3, "login.rs");
    add_check(&mut good, TestStatus::Passed);
    let s = snap(vec![first, retry, good]);
    cognition_store::save(&p.directory, KEY, &s).unwrap();
    p.refresh().unwrap();
    let book = p.view().unwrap();
    assert!(book.items.iter().any(|i| i.correction_of.is_some()));
    let xml = p.plan(&book, Utc::now() + Duration::seconds(1)).xml("试读");
    assert_eq!(xml.matches("<category>已复查").count(), 1);
    assert!(!xml.contains("<category>待确认"));
    assert_eq!(xml.matches("<category>进展汇总").count(), 1);
    assert!(xml.contains("复查通过") && xml.contains("检查失败"));
    assert!(!xml.contains(SECRET));
    let mut failed = unit(1, "login.rs");
    add_check(&mut failed, TestStatus::Failed);
    let immediate = render(vec![failed], WHEN + 1);
    assert!(immediate.contains("<title>Rust 测试失败</title>") && !immediate.contains("汇总"));
}

#[test]
fn learning_is_private_until_explicitly_enabled_and_never_interrupts() {
    let dir = tempfile::tempdir().unwrap();
    let mut u = changed(1, WHEN, Kind::Display);
    u.mode = WorkUnitMode::Learning;
    add_check(&mut u, TestStatus::Failed);
    let p = project_for(&Briefings::default(), &dir, &snap(vec![u]));
    let mut book = (*p.view().unwrap()).clone();
    assert!(p.plan(&book, at(WHEN + 9999)).ready.is_empty());
    book.preferences.learning = true;
    assert!(p.plan(&book, at(WHEN + 899)).ready.is_empty());
    let xml = p.plan(&book, at(WHEN + 900)).xml("试读");
    assert!(xml.contains("<category>学习</category>") && !xml.contains("失败"));
}

fn incoming(snapshot: &CognitionSnapshot) -> String {
    let items = model::rebuild(snapshot, &[], None);
    let editions = build(snapshot, &items);
    Plan { ready: editions.iter().filter(|e| e.urgent()).collect(), next: None }.xml("试读")
}

#[test]
fn urgent_decision_survives_lower_ranked_evidence_and_a_concurrent_failure() {
    use crate::insight::{InsightType, RiskLevel};
    let mut u = unit(1, "private/login.rs");
    add_check(&mut u, TestStatus::Failed);
    let mut s = snap(vec![u]);
    let mut choice = s.insights[0].clone();
    choice.id = "ins_1234123412341234".into();
    choice.kind = InsightType::Decision;
    choice.risk_level = RiskLevel::P1;
    choice.conclusion = SECRET.into();
    let mut gap = choice.clone();
    gap.kind = InsightType::TestGap;
    gap.risk_level = RiskLevel::P2;
    gap.id = "ins_5678567856785678".into();
    s.insights.extend([choice, gap]);
    let xml = incoming(&s);
    assert!(xml.contains("登录与身份验证需要你确认"));
    assert!(xml.contains("<title>Rust 测试失败</title>"));
    assert!(!xml.contains(SECRET) && !xml.contains("private") && !xml.contains("cargo test"));
    s.insights.reverse();
    assert_eq!(incoming(&s), xml);
    s.work_units[0].change_set.files.clear();
    assert!(!incoming(&s).contains("需要你确认"));
}

#[test]
fn high_priority_todo_does_not_promote_an_unrelated_low_risk_api_call() {
    use crate::insight::{RiskLevel, RiskSignal};
    let u = unit(1, "");
    let event = NormalizedEvent {
        id: u.events[0].clone(),
        excerpt: Excerpt { intent: SECRET.into(), has_api_call: true, ..Default::default() },
        ..Default::default()
    };
    let mut insights = crate::insight::analyze(&u, &[event]);
    let mut todo = insights[0].clone();
    todo.id = "ins_aaaaaaaaaaaaaaaa".into();
    todo.risk_level = RiskLevel::P0;
    todo.risk_signals = vec![RiskSignal::Todo];
    insights.insert(0, todo);
    let mut s = CognitionSnapshot::new(KEY, vec![u], insights);
    assert!(!incoming(&s).contains("<item>"));
    s.insights[1].risk_level = RiskLevel::P1;
    assert!(incoming(&s).contains("请优先核对外部 API"));
    s.work_units[0].events.clear();
    assert!(!incoming(&s).contains("<item>"));
}

#[test]
fn recovery_keeps_the_guid_and_waits_for_all_checks_and_the_quiet_window() {
    let failed = |n, status: TestStatus, other: bool| {
        let mut u = unit(n, "settings.rs");
        add_check(&mut u, status);
        if other {
            add_check(&mut u, status);
            u.tests.last_mut().unwrap().name = "npm test".into();
        }
        u
    };
    let first = failed(1, TestStatus::Failed, true);
    let one = failed(2, TestStatus::Passed, false);
    let both = failed(3, TestStatus::Passed, true);
    let original = render(vec![first.clone()], WHEN + 1);
    let id = original.split_once("<guid").unwrap().1.split_once("</guid>").unwrap().0;
    let partial = render(vec![first.clone(), one.clone()], WHEN + 1000);
    assert!(partial.contains("待确认") && !partial.contains("已复查"));
    assert!(partial.contains("还有 1 项待复查（npm）"));
    assert!(partial.contains("<title>Rust 测试已通过</title>"));
    assert!(partial.contains("用例失败和测试未能启动"));
    let units = vec![first, one, both];
    assert_eq!(render(units.clone(), WHEN + 902), original);
    let resolved = render(units, WHEN + 903);
    assert!(resolved.contains(id) && resolved.contains("已复查") && !resolved.contains("待确认"));
    assert_eq!(resolved.matches("<item>").count(), 2);
    assert!(resolved.contains("复查通过</title>") && resolved.contains("<title>2 项检查已通过</title>"));
}

#[test]
fn build_alert_requires_matching_recheck_and_does_not_export_arguments() {
    let run = |n, name: &str, status| {
        let mut u = unit(n, "private/network.ts");
        add_check(&mut u, status);
        u.tests[0].name = format!("{name} --token {SECRET}");
        u
    };
    let compile = run(1, "cargo test --no-run", TestStatus::Failed);
    let unrelated = run(2, "cargo test", TestStatus::Passed);
    let xml = render(vec![compile, unrelated], WHEN + 2000);
    assert!(xml.contains("<title>Rust 测试编译失败</title>") && !xml.contains("已复查") && !xml.contains(SECRET));
    assert!(xml.contains("只编译测试，用例还没运行"));
    let first = run(1, "npm run build", TestStatus::Failed);
    let test = run(2, "npm test", TestStatus::Passed);
    let now = render(vec![first.clone(), test.clone()], WHEN + 2000);
    assert!(now.contains("<title>项目构建失败</title>") && !now.contains("已复查"));
    assert!(now.contains("最早失败的步骤"));
    for (cmd, hint) in [("cargo clippy", "未通过的规则"), ("yarn typecheck", "第一处类型错误")] {
        let result = render(vec![run(1, cmd, TestStatus::Failed)], WHEN + 1);
        assert!(result.contains(hint) && !result.contains(SECRET));
    }
    assert_eq!(now.matches("<item>").count(), 1);
    let fix = run(3, "npm run build", TestStatus::Passed);
    let resolved = render(vec![first, test, fix], WHEN + 903);
    assert!(resolved.contains("已复查") && resolved.contains("（项目构建）"));
    for word in [SECRET, "--token", "npm run", "private/"] {
        assert!(!resolved.contains(word) && !now.contains(word));
    }
}

#[test]
fn later_failures_and_other_sessions_cannot_close_an_alert() {
    let mut a = unit(1, "a.ts");
    add_check(&mut a, TestStatus::Failed);
    let mut b = unit(2, "a.ts");
    add_check(&mut b, TestStatus::Passed);
    let mut c = unit(3, "a.ts");
    add_check(&mut c, TestStatus::Failed);
    let regression = render(vec![a.clone(), b.clone(), c], WHEN + 1000);
    assert!(!regression.contains("复查通过") && !regression.contains("已复查") && !regression.contains("已通过</title>"));
    b.session_id = "different".into();
    let other = render(vec![a, b], WHEN + 1000);
    assert!(other.contains("待确认") && !other.contains("已复查"));
}

#[test]
fn the_same_open_failure_is_not_reannounced_after_idle_and_can_be_fixed_later() {
    let mut first = unit(1, "settings.rs");
    add_check(&mut first, TestStatus::Failed);
    let mut retry = unit(2, "settings.rs");
    retry.start_at = WHEN + 3600;
    retry.end_at = WHEN + 3660;
    add_check(&mut retry, TestStatus::Failed);
    let mut success = unit(3, "settings.rs");
    success.start_at = WHEN + 7200;
    success.end_at = WHEN + 7210;
    add_check(&mut success, TestStatus::Passed);
    let original = render(vec![first.clone()], WHEN + 1);
    let stream = vec![retry, success, first];
    assert_eq!(render(stream.clone(), WHEN + 8109), original);
    let xml = render(stream, WHEN + 8110);
    assert_eq!(xml.matches("<item>").count(), 2);
    assert!(xml.contains("已复查") && xml.contains("进展汇总") && !xml.contains("待确认"));
}

#[test]
fn an_unstable_retry_does_not_repeat_a_still_open_alert() {
    let trials = [TestStatus::Failed, TestStatus::Passed, TestStatus::Failed];
    let work = trials
        .into_iter()
        .enumerate()
        .map(|(n, status)| {
            let mut u = unit(n + 1, "settings.rs");
            add_check(&mut u, status);
            u
        })
        .collect();
    let xml = render(work, WHEN + 9999);
    assert!(xml.contains("<title>Rust 测试失败</title>"));
    assert_eq!(xml.matches("<item>").count(), 1);
}

#[test]
fn desktop_and_rss_receive_the_same_curated_action_and_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let p = project_for(&Briefings::default(), &dir, &snap(vec![changed(1, WHEN, Kind::Action)]));
    let view = p.status(false).unwrap();
    let article = &view["selected"][0];
    let reading = &article["reading"];
    assert_eq!(reading["title"], article["title"]);
    let plain = article["description"].as_str().unwrap();
    let xml = p.plan(&p.view().unwrap(), at(WHEN + 900)).xml("试读");
    for field in ["summary", "nextAction", "evidenceSummary"] {
        let text = reading[field].as_str().unwrap();
        assert!(!text.is_empty() && plain.contains(text) && xml.contains(text));
    }
    assert!(!reading.to_string().contains(SECRET));
}

#[test]
fn separate_agents_can_share_a_session_id_without_closing_each_others_failure() {
    let mut fail = unit(1, "src/test.rs");
    fail.agent = "claude-code-hook".into();
    add_check(&mut fail, TestStatus::Failed);
    let mut ok = unit(2, "src/test.rs");
    ok.agent = "opencode-plugin".into();
    add_check(&mut ok, TestStatus::Passed);
    let trial = render(vec![fail.clone(), ok.clone()], WHEN + 990);
    assert!(trial.contains("待确认") && !trial.contains("已复查"));
    ok.agent = "claude-code-bridge".into();
    let trial = render(vec![fail, ok], WHEN + 990);
    assert!(trial.contains("已复查") && !trial.contains("待确认"));
}

#[tokio::test]
async fn clean_git_diff_restores_only_verified_entries_after_the_quiet_period() {
    manifest_turns().await;
}

pub(in crate::briefing) async fn manifest_turns() -> [WorkUnit; 3] {
    use crate::workunit::{git, review};
    let dir = tempfile::tempdir().unwrap();
    let path = std::fs::canonicalize(dir.path()).unwrap();
    let root = path.to_str().unwrap().trim_start_matches(r"\\?\");
    let manifest = path.join("package.json");
    let old = format!(r#"{{"name":"{SECRET}","private":true,"scripts":{{"test":"{SECRET}"}}}}"#);
    let command = |args: &[&str]| {
        let result = std::process::Command::new("git")
            .current_dir(root)
            .args([
                "-c",
                "core.hooksPath=.git/disabled-hooks",
                "-c",
                "commit.gpgSign=false",
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    };
    command(&["init", "-q"]);
    std::fs::write(&manifest, &old).unwrap();
    command(&["add", "--", "package.json"]);
    command(&["commit", "-qm", "original"]);
    std::fs::write(&manifest, format!(r#"{{"name":"{SECRET}"}}"#)).unwrap();
    let mut first = unit(1, "");
    let mut changes = git::collect_linked(root).await;
    changes.review = review::inspect(root, &changes, None, false).await;
    first.change_set = changes;
    let before = render(vec![first.clone()], WHEN + 1);
    assert_eq!(before.matches("<category>待确认</category>").count(), 2, "{before}");
    // A repeated turn has no new visible item. It must retain the recheck.
    let mut repeated = unit(2, "");
    let mut changes = git::collect_linked(root).await;
    changes.review = review::inspect(root, &changes, Some(&first), false).await;
    assert!(changes.review.as_ref().unwrap().page.items.is_empty());
    repeated.change_set = changes;
    let repeated: WorkUnit = serde_json::from_value(json!(&repeated)).unwrap();
    let mut final_turn = unit(3, "");
    // A superficially clean diff cannot confirm an unreadable or mismatched file.
    let mut clean = ChangeSet { base_ref: repeated.change_set.base_ref.clone(), scope: ChangeScope::WorktreeAtTurnEnd, ..Default::default() };
    clean.review = review::inspect(root, &clean, Some(&repeated), false).await;
    final_turn.change_set = clean;
    let run = |end: WorkUnit, ts| render(vec![first.clone(), repeated.clone(), end], ts);
    assert_eq!(run(final_turn.clone(), WHEN + 2000), before);
    std::fs::write(&manifest, &old).unwrap();
    let mut clean = git::collect_linked(root).await;
    assert!(clean.files.is_empty());
    clean.review = review::inspect(root, &clean, Some(&repeated), false).await;
    final_turn.change_set = clean;
    assert_eq!(run(final_turn.clone(), WHEN + 902), before);
    let xml = run(final_turn.clone(), WHEN + 903);
    assert_eq!(xml.matches("<category>已恢复</category>").count(), 2, "{xml}");
    assert_eq!(xml.matches("<category>进展汇总</category>").count(), 1);
    assert!(!xml.contains("<description>npm 包已恢复发布限制"));
    assert!(xml.contains("恢复了 test 脚本") && xml.contains("private = true"));
    assert!(!xml.contains("待确认") && !xml.contains("已通过"));
    let mut other = final_turn.clone();
    other.change_set.base_ref = Some("a".repeat(40));
    assert_eq!(run(other, WHEN + 903), before);
    [first, repeated, final_turn]
}

// Exercise every combination of pass, fail and inconclusive for two sessions.
// Each timeline has two attempts in one round and an independent later retry.
// Expected counts come directly from the outcomes, independent of grouping code.
#[test]
fn interleaved_retries_survive_their_own_quiet_window() {
    use TestStatus::{Failed, Passed, Unknown};
    let times: [i64; 6] = [0, 10, 30, 40, 2000, 2010];
    let project = Project::default();
    for case in 0..729_u32 {
        let results: [_; 6] = std::array::from_fn(|i| [Failed, Passed, Unknown][(case / 3_u32.pow(i as u32) % 3) as usize]);
        let units = times
            .iter()
            .enumerate()
            .map(|(i, delta)| {
                let mut u = unit(i + 1, "demo.rs");
                u.session_id = format!("demo-{}", i % 2);
                u.end_at = WHEN + delta;
                u.start_at = u.end_at - 1;
                add_check(&mut u, results[i]);
                u
            })
            .collect();
        let snapshot = snap(units);
        let mut book = Book::new(KEY);
        book.items = model::rebuild(&snapshot, &[], None);
        book.mobile = build(&snapshot, &book.items);
        for now in [40, 929, 930, 939, 940, 1999, 2000, 2010, 2899, 2900, 2909, 2910] {
            let mut total = 0;
            let mut closed = 0;
            for i in 0..2 {
                let [first, retry, later] = [results[i], results[i + 2], results[i + 4]];
                let failed = first == Failed || retry == Failed;
                let recovered = first == Failed && retry == Passed;
                let open = failed && !recovered;
                total += usize::from(failed) + usize::from(now >= times[i + 4] && later == Failed && !open);
                closed +=
                    usize::from(recovered && now >= times[i + 2] + 900) + usize::from(open && later == Passed && now >= times[i + 4] + 900);
            }
            let plan = project.plan(&book, at(WHEN + now));
            let count = |c| plan.ready.iter().filter(|e| e.category == c).count();
            assert!(plan.ready.iter().map(|e| &e.id).all_unique());
            assert_eq!(
                [count("待确认"), count("已复查"), count("进展汇总")],
                [total - closed, closed, closed],
                "case {case}, {results:?} at {now}"
            );
        }
    }
}

#[test]
fn quiet_digest_prioritizes_the_open_check_over_repeated_feature_work() {
    let mut first = changed(1, WHEN, Kind::Action);
    add_check(&mut first, TestStatus::Failed);
    add_check(&mut first, TestStatus::Failed);
    first.tests[1].name = "npm test".into();
    let mut second = changed(2, WHEN + 60, Kind::Action);
    add_check(&mut second, TestStatus::Passed);
    let mut noise = unit(4, "private/ui/something.vue");
    noise.start_at = WHEN + 135;
    noise.end_at = WHEN + 140;
    let history = vec![first, second, changed(3, WHEN + 120, Kind::ReadingFilter), noise];
    let early = render(history.clone(), WHEN + 1039);
    assert_eq!(early.matches("<item>").count(), 1);
    assert!(early.contains("待确认") && !early.contains("复查通过") && !early.contains("已通过"));
    let late = render(history, WHEN + 1040);
    assert_eq!(late.matches("<item>").count(), 2);
    assert_eq!(late.matches("<category>进展汇总</category>").count(), 1);
    assert!(late.contains("<title>Rust 测试已通过，另有 2 项进展</title>"));
    assert!(late.contains("<description>还有 1 项待复查（npm）"));
    assert!(late.contains("先定位第一处报错") && late.contains("学习记录可单独看") && late.contains("练习未作答也能看解析"));
    assert!(late.contains("待确认") && !late.contains("已复查"));
}

#[test]
fn a_new_failure_does_not_reopen_a_previously_cleared_part_of_a_group() {
    use TestStatus::{Failed, Passed};
    let step = |n, offset, rust: Option<TestStatus>, npm: Option<TestStatus>| {
        let mut u = unit(n, "app.rs");
        u.end_at = WHEN + offset;
        u.start_at = u.end_at - 1;
        if let Some(s) = rust {
            add_check(&mut u, s);
        }
        if let Some(s) = npm {
            add_check(&mut u, s);
            u.tests.last_mut().unwrap().name = "npm test".into();
        }
        u
    };
    let data = snap(vec![
        step(1, 0, Some(Failed), Some(Failed)),
        step(2, 10, Some(Passed), None),
        step(3, 1900, Some(Failed), None),
        step(4, 1910, None, Some(Passed)),
        step(5, 3000, Some(Passed), None),
    ]);
    let mut book = Book::new(KEY);
    book.items = model::rebuild(&data, &[], None);
    book.mobile = build(&data, &book.items);
    let p = Project::default();
    let plan = |t| p.plan(&book, at(WHEN + t));
    let first = plan(909).ready[0];
    assert!(first.reading.title.starts_with("2 项检查失败"));
    let original = |t| plan(t).ready.into_iter().find(|e| e.id == first.id).unwrap();
    let partial = original(910);
    assert!(partial.urgent() && partial.reading.title == "还有 1 项待复查（npm）");
    assert!(partial.reading.summary.contains("已有 1 项"));
    assert_eq!(partial.due, first.due);
    let pending = |t| plan(t).ready.into_iter().filter(|e| e.urgent()).collect_vec();
    assert!(pending(1899) == [partial]);
    let twice = pending(1900);
    assert_eq!(twice.len(), 2);
    assert!(twice[0].reading.title.contains("再次失败"));
    assert_ne!(twice[0].id, first.id);
    assert!(original(2809) == partial);
    assert_eq!(original(2810).category, "已复查");
    assert!(pending(2810) == [twice[0]]);
    assert!(pending(3899) == [twice[0]]);
    assert!(pending(3900).is_empty());
    assert_eq!(original(3900).category, "已复查");
}

// Read only committed trees, then use a synthetic clock. No channel is configured.
pub(crate) fn verify_history(sets: Vec<ChangeSet>) {
    let mut turns = Vec::new();
    let mut editions = 0;
    for (i, changes) in sets.into_iter().enumerate() {
        let mut u = unit(i, "");
        u.change_set = changes;
        u.start_at = WHEN + i as i64 * 60;
        u.end_at = u.start_at;
        let snapshot = snap(vec![u.clone()]);
        let rows = model::rebuild(&snapshot, &[], None);
        let selected = build(&snapshot, &rows);
        assert!(selected.len() <= 1 && selected.iter().all(|e| e.due == at(u.end_at + 900) && !e.urgent()));
        for e in &selected {
            editions += 1;
            eprintln!("phone/{i} | {} | {}", e.reading.title, e.reading.summary);
            assert!(!e.reading.title.contains(SECRET));
        }
        turns.push(u);
    }
    assert!(editions > 0 && editions < turns.len());
    let end = turns.last().unwrap().end_at;
    let count = turns.len();
    let dir = tempfile::tempdir().unwrap();
    let p = project_for(&Briefings::default(), &dir, &snap(turns));
    let book = p.view().unwrap();
    assert!(book.rss.is_none() && book.pages.is_none() && book.vault.is_none());
    let early = p.plan(&book, at(end + 899));
    assert!(early.ready.is_empty());
    assert_eq!(early.next, Some(at(end + 900)));
    let after = p.plan(&book, at(end + 900));
    assert_eq!(after.ready.len(), 1);
    assert!(!after.xml("试读").contains(SECRET));
    eprintln!("historical changes={count} individual digests={editions} one continuous session={} (synthetic clock)", after.ready.len());
    eprintln!("merged | {} | {}", after.ready[0].reading.title, after.ready[0].reading.summary);
}

#[test]
fn only_allowlisted_job_purposes_reach_the_phone_and_stay_out_of_immediate_alerts() {
    let mut u = changed(1, WHEN, Kind::Automation);
    let item = &mut u.change_set.review.as_mut().unwrap().page.items[0];
    item.title = format!("工作流里出现了「{SECRET}」步骤名");
    assert!(!render(vec![u.clone()], WHEN + 901).contains("<item>"));
    let title = "工作流新增构建步骤";
    u.change_set.review.as_mut().unwrap().page.items[0].title = title.into();
    assert!(!render(vec![u.clone()], WHEN + 899).contains("<item>"));
    let xml = render(vec![u], WHEN + 900);
    assert!(xml.contains(title) && xml.contains("构建日志") && !xml.contains("待确认"));
}

pub(in crate::briefing) async fn workflow_turn() -> WorkUnit {
    use crate::workunit::{git, review};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap();
    let root = path.to_str().unwrap().trim_start_matches(r"\\?\");
    let jobs = path.join(".github/workflows");
    std::fs::create_dir_all(&jobs).unwrap();
    let git = std::process::Command::new("git").current_dir(root).args(["init", "-q"]).output().unwrap();
    assert!(git.status.success());
    for (name, body) in [("verify", "run: npm test"), ("archive", "uses: actions/upload-artifact@v4\n        with:\n          path: out")] {
        let yaml = format!("on: push\njobs:\n  {name}:\n    runs-on: ubuntu-latest\n    steps:\n      - name: {SECRET}\n        {body}\n");
        std::fs::write(jobs.join(format!("{name}.yml")), yaml).unwrap();
    }
    let mut turn = unit(13, "");
    let mut changes = git::collect_linked(root).await;
    changes.review = review::inspect(root, &changes, None, false).await;
    assert_eq!(changes.complete_review().map(|r| r.page.items.len()), Some(2), "{changes:?}");
    turn.change_set = changes;
    turn.session_id = "workflow-only".into();
    turn
}

#[tokio::test]
async fn two_workflows_make_one_redacted_result_at_the_deadline() {
    let turn = workflow_turn().await;
    let due = turn.end_at + 900;
    assert!(!render(vec![turn.clone()], due - 1).contains("<item>"));
    let xml = render(vec![turn], due);
    assert!(xml.contains("工作流新增自动测试步骤，配置了产物上传"));
    assert_eq!(xml.matches("<item>").count(), 1);
    assert!(!xml.contains("npm test") && !xml.contains(".github") && !xml.contains("待确认"));
}
