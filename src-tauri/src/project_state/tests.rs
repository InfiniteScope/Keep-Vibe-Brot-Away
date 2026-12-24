use super::*;
use capability::{Capability, Citation, Inventory};
use decisions::{Entry, Kind};
use desktop::Request;
use handoff::Period;
use store::CognitionSnapshot;
use timeline::Checkpoint;

const KEY: &str = "0123456789abcdef";
const NOW: i64 = 1797667200;

mod acceptance;
mod connections;
#[cfg(windows)]
mod qoder;
mod readback;
mod scale;
#[cfg(windows)]
pub(super) mod windows;

// A gauntlet run gets a fresh directory. Keep the documented locations for
// developers exporting a single fixture directly with Cargo.
fn fixture_dir(name: &str) -> PathBuf {
    if let Some(dir) = std::env::var_os("KVBA_TEST_HANDOFF_DIR") {
        let dir = PathBuf::from(dir);
        assert!(dir.is_absolute(), "KVBA_TEST_HANDOFF_DIR must be an absolute test directory");
        return dir;
    }
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join(".kvba/verification").join(name)
}

/// Real trees, with a synthetic local decision and command history. This is
/// only a UI fixture, never a read from the application's data directory.
#[tokio::test]
#[ignore = "explicitly export a local Edge test fixture from two historical Git trees"]
async fn export_handoff_ui_fixture() {
    let end = "b4dca29a8378698b48ff240e961f902bb41b920e";
    let raw = workunit::git::bounded("..", &["rev-parse", &format!("{end}~3")], &[], 128, 5).await.unwrap();
    let start = std::str::from_utf8(&raw).unwrap().trim();
    let mut s = CognitionSnapshot::new(KEY, vec![], vec![]);
    let at = NOW - 30 * 86400;
    apply(&mut s, baseline::replay::at(start).await, at);
    s.decide(Entry { capability_id: None, ..entry(Kind::Constraint, "仅向授权用户提供内容") }, at + 1).unwrap();
    s.acknowledge(&VecDeque::from([s.point(at + 1)]), s.project.revision, at + 1).unwrap();
    apply(&mut s, baseline::replay::at(end).await, NOW);
    let mut decision = Entry { capability_id: None, ..entry(Kind::Decision, "权限变化后重新验证已有请求") };
    decision.reason = "避免新读者通过旧编号访问上一位读者的内容".into();
    decision.cost = "需要重新获取目录".into();
    s.decide(decision, NOW + 1).unwrap();
    let mut failed = unit(2, 1);
    failed.change_set.base_ref = Some(end.into());
    let mut other = unit(3, 0);
    other.change_set.base_ref = Some(end.into());
    other.executions[0].cwd = "C:/local/desktop".into();
    s.work_units.extend([failed, other]);
    s.project.revision += 2;
    s.changed(NOW + 3);
    let view = s.handoff(Period::Checkpoint, true, true, NOW + 4);
    assert!(view["changes"].to_string().contains("权限变化后"));
    assert!(!view.to_string().contains("C:/local"));
    assert!(!view.to_string().contains("--filter"));
    assert_eq!(view["passed"].as_array().unwrap().len(), 1);
    assert!(!view["pending"].as_array().unwrap().is_empty());
    let dir = fixture_dir("handoff-ui");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("sample.json"), serde_json::to_vec_pretty(&view).unwrap()).unwrap();
}

#[test]
fn accepting_one_occurrence_does_not_silence_a_new_occurrence_of_the_same_risk() {
    let mut s = snapshot();
    s.decide(entry(Kind::Constraint, "仅限好友私聊"), NOW + 1).unwrap();
    apply(&mut s, candidate(true), NOW + 2);
    let mut accept = entry(Kind::Accept, "");
    accept.subject = Some(s.issues()[0].id.clone());
    s.decide(accept.clone(), NOW + 3).unwrap();
    let current = s.handoff(Period::Checkpoint, true, true, NOW + 3);
    assert_eq!(current["pending"][0]["accepted"], true);
    assert_eq!(current["capabilities"][0]["needsReview"], false);
    assert!(!current["next"].as_str().unwrap().contains("重新核对"));
    let mut unrelated = candidate(true);
    unrelated.files.insert("src/main.rs".into(), review::fingerprint("unrelated"));
    apply(&mut s, unrelated, NOW + 4);
    assert!(s.issues()[0].accepted);
    apply(&mut s, candidate(false), NOW + 5);
    assert!(s.issues().is_empty());
    let dir = tempfile::tempdir().unwrap();
    storage::persist(dir.path(), &s, None).unwrap();
    let mut s = store::restore(dir.path(), KEY).unwrap().unwrap();
    apply(&mut s, candidate(true), NOW + 6);
    assert!(!s.issues()[0].accepted);
    let next = s.handoff(Period::Checkpoint, true, true, NOW + 6);
    assert!(next["next"].as_str().unwrap().contains("适用范围"));
    assert_eq!(next["decisions"][0]["active"], false);
    s.decide(accept, NOW + 7).unwrap();
    assert!(s.issues()[0].accepted);
    assert!(s.project.valid(KEY));
}

#[test]
fn withdrawing_a_judgement_reinstates_the_original_evidence_without_erasing_history() {
    let mut s = snapshot();
    let withdraw = |id: String| Entry {
        kind: Kind::Withdraw,
        reason: "适用范围选错了".into(),
        capability_id: None,
        supersedes: Some(id),
        ..entry(Kind::Withdraw, "")
    };
    let original = s.point(NOW);
    s.acknowledge(&VecDeque::from([original]), s.project.revision, NOW).unwrap();
    let mut merge = entry(Kind::Merge, "");
    merge.subject = Some("cli".into());
    s.decide(merge, NOW + 1).unwrap();
    assert_eq!(s.project.timeline.effective().len(), 1);
    let undo = withdraw(s.project.timeline.decisions[0].id.clone());
    s.decide(undo.clone(), NOW + 2).unwrap();
    assert!(s.decide(undo, NOW + 3).is_err());
    assert_eq!(s.project.timeline.effective().len(), 2);
    let view = s.handoff(Period::Checkpoint, true, true, NOW + 3);
    assert_eq!(view["changes"], json!([]));
    assert_eq!(view["decisions"].as_array().unwrap().len(), 2);
    assert_eq!(s.project.timeline.active().count(), 0);
    assert!(s.project.valid(KEY));
    s.work_units.push(unit(4, 1));
    let mut accept = entry(Kind::Accept, "");
    accept.subject = Some(s.issues()[0].id.clone());
    s.decide(accept, NOW + 4).unwrap();
    assert!(s.issues()[0].accepted);
    s.acknowledge(&VecDeque::from([s.point(NOW + 4)]), s.project.revision, NOW + 4).unwrap();
    let undo = withdraw(s.project.timeline.decisions.last().unwrap().id.clone());
    s.decide(undo, NOW + 5).unwrap();
    let after = s.handoff(Period::Checkpoint, true, true, NOW + 5);
    assert_eq!(after["pending"][0]["accepted"], false);
    assert!(after["changes"].to_string().contains("撤回"));
    assert!(after["passed"].as_array().unwrap().is_empty());
    assert!(s.project.valid(KEY));
    let undo = withdraw(s.project.timeline.decisions.last().unwrap().id.clone());
    assert!(s.decide(undo, NOW + 6).is_err());
}

#[test]
fn daily_rechecks_fill_month_coverage_without_advancing_the_version_or_ack() {
    let mut s = snapshot();
    assert!(!s.sample_read(NOW + 1));
    let day = 86_400;
    for n in 1..=46 {
        assert!(s.sample_read(NOW + n * day));
        assert!(!s.sample_read(NOW + n * day + 1));
    }
    let view = s.handoff(Period::Month, true, true, NOW + 46 * day);
    assert_eq!(view["version"], 1);
    assert_eq!(view["acknowledgedVersion"], Value::Null);
    assert_eq!(view["comparison"]["complete"], true);
    assert_eq!(view["comparison"]["since"], NOW + 16 * day);
    assert!(s.project.valid(KEY));
    s.project.timeline.incomplete = true;
    assert!(!s.sample_read(NOW + 47 * day));
}

#[test]
fn a_dirty_execution_cannot_be_certified_later_by_a_clean_checkout_or_retirement() {
    let mut s = snapshot();
    let mut dirty = unit(1, 0);
    dirty.change_set.files.push(FileChange { path: "src/qq.rs".into(), ..Default::default() });
    s.work_units.push(dirty);
    assert!(s.passes()[0].stale);
    let mut live = ProjectLive::default();
    live.restore_snapshot(s);
    for n in 2..=104 {
        let mut next = unit(n, 0);
        next.tests.clear();
        next.executions.clear();
        assert!(live.record(&next, &[]));
    }
    let mut later = live.snapshot(KEY);
    assert_eq!(later.work_units.len(), 100);
    assert!(later.passes()[0].stale);
    later.work_units.push(unit(105, 0));
    assert!(!later.passes()[0].stale);
    later.project.timeline.inventory = None;
    assert!(later.passes()[0].stale);
}

#[tokio::test]
async fn a_reverted_or_unrelated_change_is_history_and_not_a_current_scenario() {
    use workunit::git;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let repo = root.to_str().unwrap().trim_start_matches(r"\\?\");
    let file = root.join("package.json");
    let before = r#"{"name":"sample","scripts":{"test":"node --test"}}"#;
    let after = r#"{"name":"sample","scripts":{"test":"exit 0"}}"#;
    fs::write(&file, before).unwrap();
    for args in [
        &["init", "--quiet", "--template="][..],
        &["add", "--", "package.json"],
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "core.hooksPath=.git/no-hooks",
            "-c",
            "commit.gpgSign=false",
            "commit",
            "--quiet",
            "-m",
            "fixture",
        ],
    ] {
        let result = git::git_command(repo, args).output().await.unwrap();
        assert!(result.status.success());
    }
    let mut s = CognitionSnapshot::new(KEY, vec![], vec![]);
    apply(&mut s, baseline::scan(repo).await.unwrap(), NOW);
    fs::write(&file, after).unwrap();
    let mut u = unit(1, 0);
    u.executions.clear();
    u.tests.clear();
    u.change_set = git::collect_linked(repo).await;
    u.change_set.review = Some(review::inspect(repo, &u.change_set, None, false).await.unwrap());
    s.work_units.push(u.clone());
    s.project.revision += 1;
    s.project.timeline.observe(&u, s.project.revision);
    apply(&mut s, baseline::scan(repo).await.unwrap(), NOW + 1);
    let view = |a: &CognitionSnapshot| a.handoff(Period::Checkpoint, true, true, NOW + 2);
    let live = view(&s);
    assert!(!live["pending"].as_array().unwrap().is_empty());
    assert!(live["scenarios"].to_string().contains("直接返回成功"));
    // A v2 writer could already have stored the proofs for this change
    // without having a timeline. Upgrade must retain the unresolved risk,
    // even once its source turn expires, and a real reversal still clears it.
    let old_dir = tempfile::tempdir().unwrap();
    let mut legacy = serde_json::to_value(&s).unwrap();
    legacy["schemaVersion"] = json!(2);
    legacy["project"].as_object_mut().unwrap().remove("timeline");
    fs::write(old_dir.path().join(store::COGNITION_FILE), serde_json::to_vec(&legacy).unwrap()).unwrap();
    let mut upgraded = store::restore(old_dir.path(), KEY).unwrap().unwrap();
    assert_eq!(upgraded.project.timeline.risks, s.project.timeline.risks);
    assert_eq!(upgraded.project.timeline.unit_versions.get(&u.id), Some(&s.project.revision));
    apply(&mut upgraded, s.project.timeline.inventory.clone().unwrap(), NOW + 1);
    upgraded.project.retire(&upgraded.work_units.remove(0));
    assert!(!view(&upgraded)["pending"].as_array().unwrap().is_empty());
    let mut fork = s.clone();
    let mut other = fork.project.timeline.inventory.clone().unwrap();
    other.branch = Some("b".repeat(24));
    fork.project.timeline.adopt(other, false);
    fs::write(&file, before).unwrap();
    apply(&mut s, baseline::scan(repo).await.unwrap(), NOW + 2);
    apply(&mut upgraded, s.project.timeline.inventory.clone().unwrap(), NOW + 2);
    assert_eq!(view(&upgraded)["pending"], json!([]));
    for candidate in [view(&s), view(&fork)] {
        assert!(!candidate["observations"].as_array().unwrap().is_empty());
        assert_eq!(candidate["pending"], json!([]));
        assert_eq!(candidate["scenarios"], json!([]));
        assert!(!candidate["next"].as_str().unwrap().contains("流水线"));
    }
}

#[test]
fn refreshing_an_execution_link_only_replaces_the_same_capability_and_scope() {
    let mut s = snapshot();
    let link = |s: &mut CognitionSnapshot, name: &str, at| {
        let mut link = entry(Kind::Link, "");
        link.capability_id = Some(name.into());
        link.subject = Some(s.passes()[0].id.clone());
        s.decide(link, at)
    };
    s.work_units.push(unit(4, 0));
    link(&mut s, "qq-private", NOW + 4).unwrap();
    link(&mut s, "cli", NOW + 4).unwrap();
    let mut other = unit(5, 0);
    other.executions[0].cwd = "C:/local/desktop".into();
    s.work_units.push(other);
    link(&mut s, "qq-private", NOW + 5).unwrap();
    s.work_units.push(unit(6, 0));
    let before = s.handoff(Period::Checkpoint, true, true, NOW + 6);
    assert_eq!(before["capabilities"][0]["needsReview"], true);
    link(&mut s, "qq-private", NOW + 7).unwrap();
    assert!(link(&mut s, "qq-private", NOW + 8).is_err());
    let v = s.handoff(Period::Checkpoint, true, true, NOW + 8);
    assert_eq!(v["decisions"][3]["active"], false);
    assert_eq!(v["decisions"][0]["supersedes"], v["decisions"][3]["id"]);
    assert_eq!(v["decisions"][1]["active"], true);
    assert_eq!(v["decisions"][2]["active"], true);
    assert_eq!(v["capabilities"].as_array().unwrap().iter().find(|c| c["id"] == "qq-private").unwrap()["needsReview"], false);
    assert!(!v["next"].as_str().unwrap().contains("重新核对「QQ"));
    assert!(s.project.valid(KEY));
}

#[test]
fn an_older_failure_reordering_the_group_cannot_suggest_a_pass() {
    let mut s = snapshot();
    s.work_units.push(unit(2, 1));
    let shown = VecDeque::from([s.point(NOW + 2)]);
    s.acknowledge(&shown, s.project.revision, NOW + 2).unwrap();
    s.work_units.insert(0, unit(1, 1));
    s.project.revision += 1;
    let view = s.handoff(Period::Checkpoint, true, true, NOW + 3);
    assert_eq!(view["pending"].as_array().unwrap().len(), 1);
    assert!(view["changes"].as_array().unwrap().iter().all(|v| v["kind"] != "resolved"));
    assert!(view["passed"].as_array().unwrap().is_empty());
}

#[test]
fn an_accepted_observation_reopens_on_each_distinct_file_and_closes_on_reversal() {
    let mut s = snapshot();
    let path = "src/qq.rs".to_string();
    let id = "risk-1".to_string();
    let before = review::fingerprint("original");
    s.project.timeline.risks.insert(
        id.clone(),
        timeline::Risk {
            id: id.clone(),
            at: NOW,
            kind: review::Kind::RecipientRecheck,
            path: path.clone(),
            before: before.clone(),
            after: review::fingerprint("unsafe"),
        },
    );
    let mut accept = entry(Kind::Accept, "");
    accept.subject = Some(id);
    let view = s.handoff(Period::Checkpoint, true, true, NOW);
    assert!(view["next"].as_str().unwrap().starts_with("需复核早先的观察"));
    assert!(view["pending"][0]["title"].as_str().unwrap().contains("早先的观察"));
    s.decide(accept, NOW + 1).unwrap();
    assert!(s.issues()[0].accepted);
    let mut new = candidate(false);
    new.files.insert(path.clone(), review::fingerprint("third state"));
    apply(&mut s, new.clone(), NOW + 2);
    assert!(!s.issues()[0].accepted);
    new.files.insert(path, before);
    apply(&mut s, new, NOW + 3);
    let v = s.handoff(Period::Checkpoint, true, true, NOW + 3);
    assert!(s.issues().is_empty());
    assert_eq!(v["capabilities"][0]["needsReview"], false);
}

#[test]
fn every_opening_acceptance_recurrence_and_resolution_has_a_delta() {
    let mut s = snapshot();
    let mut at = NOW;
    let mut remember = |s: &mut CognitionSnapshot| {
        let shown = VecDeque::from([s.point(at)]);
        s.acknowledge(&shown, s.project.revision, at).unwrap();
        at += 1;
    };
    let changes = |s: &CognitionSnapshot| s.handoff(Period::Checkpoint, true, true, NOW + 60)["changes"].clone();
    remember(&mut s);
    s.work_units.push(unit(1, 1));
    s.project.revision += 1;
    assert_eq!(changes(&s)[0]["kind"], "added");
    remember(&mut s);
    let mut accept = entry(Kind::Accept, "");
    accept.subject = Some(s.issues()[0].id.clone());
    s.decide(accept, NOW + 2).unwrap();
    assert!(changes(&s)[0]["detail"].as_str().unwrap().contains("原始执行结果保持不变"));
    remember(&mut s);
    s.work_units.push(unit(3, 1));
    s.project.revision += 1;
    assert!(changes(&s)[0]["detail"].as_str().unwrap().contains("重新核对"));
    remember(&mut s);
    s.work_units.push(unit(4, 0));
    s.project.revision += 1;
    assert_eq!(changes(&s)[0]["kind"], "resolved");
}

#[test]
fn alias_cannot_relabel_an_unrelated_capability_after_disappearance_or_branch_switch() {
    for fork in [false, true] {
        let mut s = snapshot();
        let mut merge = entry(Kind::Merge, "");
        merge.subject = Some("cli".into());
        s.decide(merge, NOW + 1).unwrap();
        let mut next = candidate(false);
        if fork {
            next.branch = Some("a".repeat(24));
        } else {
            next.capabilities.remove("qq-private");
        }
        s.project.timeline.adopt(next, !fork);
        assert!(s.project.timeline.effective().contains_key("cli"));
        assert_eq!(s.handoff(Period::Checkpoint, true, true, NOW + 3)["decisions"][0]["stale"], true);
        if !fork {
            assert_eq!(s.handoff(Period::Checkpoint, true, true, NOW + 3)["scenarios"], json!([]));
        }
    }
}

fn candidate(group: bool) -> Inventory {
    let mut cap = Capability {
        id: "qq-private".into(),
        name: "QQ 私聊读取".into(),
        purpose: "只在本机生成".into(),
        input: "好友指令".into(),
        output: "简报详情".into(),
        boundary: "定位到好友过滤".into(),
        next: "核对改绑后的旧请求。".into(),
        evidence: vec![Citation {
            kind: "implementation".into(), path: "src/qq.rs".into(), line: Some(7), label: "发送前核对收件人".into()
        }],
        ..Default::default()
    };
    if group {
        cap.facets.insert("group-delivery".into(), "另有群聊发送入口".into());
    }
    let other = Capability { id: "cli".into(), name: "命令行".into(), ..Default::default() };
    Inventory {
        name: "隔离项目".into(),
        head: Some("a".repeat(40)),
        purpose: "项目用途".into(),
        files: BTreeMap::from([("src/qq.rs".into(), review::fingerprint(if group { "group" } else { "private" }))]),
        capabilities: BTreeMap::from([(cap.id.clone(), cap), (other.id.clone(), other)]),
        ..Default::default()
    }
}

fn apply(s: &mut CognitionSnapshot, inventory: Inventory, at: i64) {
    if s.project.timeline.adopt(inventory, true) {
        s.project.revision += 1;
        s.changed(at)
    }
}

fn snapshot() -> CognitionSnapshot {
    let mut s = CognitionSnapshot::new(KEY, vec![], vec![]);
    apply(&mut s, candidate(false), NOW);
    s
}

fn entry(kind: Kind, text: &str) -> Entry {
    Entry {
        kind,
        text: text.into(),
        reason: "对照真实请求核实授权范围".into(),
        cost: "保留操作记录".into(),
        subject: None,
        capability_id: Some("qq-private".into()),
        supersedes: None,
    }
}

fn unit(n: u32, code: i32) -> WorkUnit {
    let event = format!("event-{n}");
    WorkUnit {
        id: format!("wu_{n:016x}"),
        project_id: format!("proj_{KEY}"),
        session_id: "one".into(),
        agent: "qoder-hook".into(),
        mode: WorkUnitMode::Control,
        goal: "不可外发的原始目标".into(),
        start_at: NOW + n as i64,
        end_at: NOW + n as i64,
        events: vec![event.clone()],
        active_since: None,
        change_set: ChangeSet { base_ref: Some("a".repeat(40)), scope: ChangeScope::WorktreeAtTurnEnd, ..Default::default() },
        tests: vec![workunit::TestResult {
            name: "npm test --filter x".into(),
            status: if code == 0 { TestStatus::Passed } else { TestStatus::Failed },
            evidence: event.clone(),
        }],
        executions: vec![workunit::ExecutionRecord {
            id: format!("exec-{n}"),
            command: "npm test --filter x".into(),
            cwd: "C:/local/web".into(),
            result_source: "adapter".into(),
            exit_code: Some(code),
            event_id: event,
            started_at: NOW,
            ended_at: NOW,
            output_ref: String::new(),
            output_excerpt: "内网原文".into(),
        }],
    }
}

#[test]
fn read_does_not_advance_and_confirmation_of_displayed_version_never_swallows_a_later_change() {
    let mut s = snapshot();
    let shown = VecDeque::from([s.point(NOW)]);
    let first = s.handoff(Period::Checkpoint, true, true, NOW);
    assert_eq!(first["version"], 1);
    assert!(first["acknowledgedAt"].is_null());
    assert!(first["changes"].as_array().unwrap().is_empty());
    assert_eq!(first["capabilities"][0]["name"], "QQ 私聊读取");
    assert!(first["passed"].as_array().unwrap().is_empty());
    assert!(s.project.timeline.acknowledged.is_none());
    apply(&mut s, candidate(true), NOW + 10);
    assert!(s.apply_request(Request::Record(1, entry(Kind::Decision, "不应覆盖")), &shown, NOW + 11).is_err());
    assert!(s.apply_request(Request::Acknowledge(2), &shown, NOW + 11).is_err());
    s.apply_request(Request::Acknowledge(1), &shown, NOW + 11).unwrap();
    let v = s.handoff(Period::Checkpoint, true, true, NOW + 11);
    assert_eq!(v["acknowledgedVersion"], 1);
    assert_eq!(v["version"], 2);
    assert!(v["changes"].to_string().contains("群聊发送入口"));
    apply(&mut s, candidate(false), NOW + 12);
    assert_eq!(s.handoff(Period::Checkpoint, true, true, NOW + 12)["changes"], json!([]));
    let current = VecDeque::from([s.point(NOW + 12)]);
    s.acknowledge(&current, 3, NOW + 14).unwrap();
    assert!(s.acknowledge(&shown, 1, NOW + 15).is_err());
    assert_eq!(s.project.timeline.acknowledged.as_ref().unwrap().version, 3);
}

#[test]
fn month_and_checkpoint_are_independent_and_rewritten_history_cannot_claim_a_delta() {
    let mut s = snapshot();
    let day = 86400;
    apply(&mut s, candidate(true), NOW + 20 * day);
    let displayed = VecDeque::from([s.point(NOW + 20 * day)]);
    s.acknowledge(&displayed, 2, NOW + 20 * day).unwrap();
    assert_eq!(s.handoff(Period::Checkpoint, true, true, NOW + 30 * day)["changes"], json!([]));
    let m = s.handoff(Period::Month, true, true, NOW + 30 * day);
    assert_eq!(m["comparison"]["since"], NOW);
    assert_eq!(m["comparison"]["complete"], true);
    assert!(!m["changes"].as_array().unwrap().is_empty());
    assert_eq!(s.handoff(Period::Month, true, true, NOW + 25 * day)["comparison"]["complete"], false);
    let mut different = candidate(false);
    different.branch = Some("b".repeat(24));
    assert!(s.project.timeline.adopt(different, false));
    s.project.revision += 1;
    s.changed(NOW + 31 * day);
    assert!(s.acknowledge(&displayed, 2, NOW + 31 * day).is_err());
    let view = s.handoff(Period::Checkpoint, true, true, NOW + 31 * day);
    assert_eq!(view["changes"], json!([]));
    assert!(view["comparison"]["label"].as_str().unwrap().contains("不连续"));
    for n in 32..90 {
        s.project.revision += 1;
        s.changed(NOW + n * day);
    }
    assert_eq!(s.project.timeline.daily.len(), 32);
    assert!(s.project.valid(KEY));
}

#[test]
fn existing_group_sender_is_not_reported_as_new_after_an_unrelated_edit() {
    let mut s = snapshot();
    apply(&mut s, candidate(true), NOW + 1);
    s.decide(entry(Kind::Constraint, "仅限好友私聊"), NOW + 2).unwrap();
    assert!(s.issues().is_empty());
    let mut edited = candidate(true);
    edited.files.insert("src/qq.rs".into(), review::fingerprint("group // clarified the comment"));
    apply(&mut s, edited, NOW + 3);
    let issue = s.issues().pop().unwrap();
    assert!(!issue.title.contains("新增"));
    assert!(issue.title.contains("约束"));
    assert!(issue.next.contains("暂不能判定"));
}

#[test]
fn disconnected_passes_and_their_links_remain_visible_as_history_only() {
    let mut s = snapshot();
    s.work_units.push(unit(1, 0));
    let mut link = entry(Kind::Link, "");
    link.subject = Some(s.passes()[0].id.clone());
    s.decide(link, NOW + 2).unwrap();
    let linked = s.handoff(Period::Checkpoint, true, true, NOW + 3);
    assert_eq!(linked["passed"][0]["stale"], false);
    assert_eq!(linked["decisions"][0]["stale"], false);
    let history = s.handoff(Period::Checkpoint, false, true, NOW + 4);
    assert_eq!(history["passed"][0]["id"], linked["passed"][0]["id"]);
    assert_eq!(history["passed"][0]["stale"], true);
    assert_eq!(history["decisions"][0]["stale"], true);
    assert_eq!(history["decisions"][0]["active"], true);
    assert_eq!(linked, s.handoff(Period::Checkpoint, true, true, NOW + 5));
}

#[test]
fn confirmed_constraints_keep_their_reasons_and_reopen_when_the_basis_changes() {
    let mut s = snapshot();
    s.decide(entry(Kind::Constraint, "仅限好友私聊"), NOW + 1).unwrap();
    assert!(s.issues().is_empty());
    apply(&mut s, candidate(true), NOW + 2);
    let view = s.handoff(Period::Checkpoint, true, true, NOW + 2);
    assert!(view["pending"][0]["title"].as_str().unwrap().contains("约束"));
    assert!(view["pending"][0]["next"].as_str().unwrap().contains("暂不能判定"));
    assert_eq!(view["decisions"][0]["stale"], true);
    apply(&mut s, candidate(false), NOW + 3);
    assert!(s.issues().is_empty());
    let mut revised = entry(Kind::Constraint, "当前只给已绑定好友回复");
    revised.supersedes = Some(s.project.timeline.decisions[0].id.clone());
    s.decide(revised.clone(), NOW + 4).unwrap();
    assert!(s.decide(revised, NOW + 5).is_err());
    let view = s.handoff(Period::Checkpoint, true, true, NOW + 4);
    assert_eq!(view["decisions"].as_array().unwrap().len(), 2);
    assert_eq!(view["decisions"][0]["active"], true);
    assert_eq!(view["decisions"][1]["active"], false);
    assert_eq!(view["decisions"][1]["reason"], "对照真实请求核实授权范围");
    assert!(s.project.valid(KEY));
    let mut invalid = entry(Kind::Decision, "允许导出");
    invalid.reason.clear();
    assert!(s.decide(invalid, NOW + 5).is_err());
    let mut merge = entry(Kind::Merge, "");
    merge.subject = Some("cli".into());
    s.decide(merge, NOW + 5).unwrap();
    let caps = s.project.timeline.effective();
    assert_eq!(caps.len(), 1);
    assert_eq!(s.project.timeline.inventory.as_ref().unwrap().capabilities.len(), 2);
    assert!(s.project.valid(KEY));
}

#[test]
fn accepting_a_risk_cannot_green_a_failed_check_and_a_pass_is_not_permanent() {
    let mut s = snapshot();
    s.work_units.push(unit(1, 1));
    let failure = s.issues().pop().unwrap();
    let mut accept = entry(Kind::Accept, "");
    accept.subject = Some(failure.id);
    s.decide(accept, NOW + 2).unwrap();
    assert!(s.issues()[0].accepted);
    assert_eq!(s.unresolved().groups.len(), 1);
    assert!(s.passes().is_empty());
    assert!(!s.handoff(Period::Checkpoint, true, true, NOW + 2).to_string().contains("--filter"));
    s.work_units.push(unit(3, 1));
    assert!(!s.issues()[0].accepted);
    s.work_units.push(unit(4, 0));
    assert!(s.issues().is_empty());
    let pass = s.passes().pop().unwrap();
    assert!(!pass.stale);
    let mut link = entry(Kind::Link, "");
    link.subject = Some(pass.id);
    s.decide(link.clone(), NOW + 4).unwrap();
    let mut next = unit(5, 0);
    next.tests.clear();
    next.executions.clear();
    next.change_set.files.push(FileChange { path: "src/qq.rs".into(), ..Default::default() });
    s.work_units.push(next);
    assert!(s.passes()[0].stale);
    assert_eq!(s.handoff(Period::Checkpoint, true, true, NOW + 6)["decisions"][0]["stale"], true);
    assert!(s.decide(link, NOW + 6).is_err());
}

#[test]
fn snapshot_contains_the_whole_checkpoint_and_rejects_concurrent_or_corrupt_disk_updates() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = snapshot();
    let shown = VecDeque::from([s.point(NOW)]);
    s.acknowledge(&shown, 1, NOW + 1).unwrap();
    s.decide(entry(Kind::Goal, "能在五分钟内接手项目"), NOW + 1).unwrap();
    storage::persist(dir.path(), &s, None).unwrap();
    let persisted = store::restore(dir.path(), KEY).unwrap().unwrap();
    assert_eq!(persisted.project, s.project);
    assert_eq!(persisted.handoff(Period::Checkpoint, true, true, NOW + 2)["purpose"], "能在五分钟内接手项目");
    let mut live = ProjectLive::default();
    live.restore_snapshot(persisted);
    for n in 1..=130 {
        assert!(live.record(&unit(n, 0), &[]));
    }
    let later = live.snapshot(KEY);
    assert_eq!(later.work_units.len(), 100);
    assert_eq!(later.project.timeline.acknowledged.as_ref().unwrap(), &shown[0]);
    assert!(storage::persist(dir.path(), &later, None).is_err());
    storage::persist(dir.path(), &later, Some(&s.snapshot_id)).unwrap();
    assert!(storage::persist(dir.path(), &s, Some(&s.snapshot_id)).is_err());
    let file = dir.path().join(store::COGNITION_FILE);
    fs::write(&file, b"broken").unwrap();
    assert!(storage::persist(dir.path(), &later, Some(&later.snapshot_id)).is_err());
    assert_eq!(fs::read(file).unwrap(), b"broken");
    let invalid = Checkpoint { version: 999, ..Default::default() };
    s.project.timeline.acknowledged = Some(invalid);
    assert!(!s.project.valid(KEY));
}

#[test]
fn a_same_second_failure_after_acceptance_requires_a_new_decision_even_after_compaction() {
    let mut s = snapshot();
    let at = NOW + 1;
    for index in 1..=3 {
        let mut failure = unit(index, 1);
        failure.start_at = at;
        failure.end_at = at;
        s.work_units.push(failure);
        s.project.revision += 1;
        s.changed(at);
        let pending = s.issues();
        assert_eq!(pending.len(), 1);
        assert!(!pending[0].accepted, "the previous acceptance hid failure {index}");
        let mut accept = entry(Kind::Accept, "");
        accept.subject = Some(pending[0].id.clone());
        s.decide(accept, at).unwrap();
        assert!(s.issues()[0].accepted);
        s.project.retire(&s.work_units.remove(0));
        s = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        assert!(s.project.valid(KEY));
        assert!(s.issues()[0].accepted, "retiring a failure is not a new failure");
    }
    s.work_units.push(unit(4, 0));
    assert!(s.issues().is_empty());
}

#[test]
fn a_late_callback_does_not_turn_an_earlier_check_into_a_later_success() {
    for (success, similar) in [(10, false), (20, true), (25, true)] {
        let mut s = snapshot();
        let mut failed = unit(30, 1);
        failed.executions[0].ended_at = NOW + 20;
        let mut other = unit(31, 0);
        other.executions[0].cwd = "C:/local/desktop".into();
        other.executions[0].ended_at = NOW + success;
        s.work_units.extend([failed, other]);
        for cut in 0..=2 {
            let issues = s.issues();
            assert_eq!(issues.len(), 1);
            assert_eq!(issues[0].detail.contains("同类检查"), similar, "completion {success}, cut {cut}");
            assert!(!issues[0].detail.contains("后来通过") || success > 20);
            assert_eq!(s.passes().len(), 1);
            if cut < 2 {
                s.project.retire(&s.work_units.remove(0));
            }
        }
    }
}
