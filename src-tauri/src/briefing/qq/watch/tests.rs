use super::*;

#[test]
fn interprets_supported_concerns_without_free_text() {
    for (s, kind) in [
        ("以后凡是涉及用户数据上传的改动都告诉我", Kind::Upload),
        ("帮我关注这个性能问题有没有真正解决", Kind::Performance),
        ("这个项目必须支持离线使用，后续注意有没有破坏这个要求", Kind::Offline),
        ("支付失败自动重试", Kind::PaymentRetry),
        ("登录性能", Kind::LoginSpeed),
        ("Redis 挂了怎么办", Kind::Redis),
    ] {
        assert_eq!(Kind::infer(s), Some(kind));
    }
    assert_eq!(Kind::infer("发起会议"), None);
}

use super::super::pairing::Channel;
use super::super::push::batch;
use crate::briefing::tests::{KEY, add_check, project_for, snap, unit};

fn setup(units: Vec<WorkUnit>) -> (tempfile::TempDir, Arc<Project>) {
    let dir = tempfile::tempdir().unwrap();
    let p = project_for(&Briefings::default(), &dir, &snap(units));
    let channel = Channel::seal(KEY, 3001, 10001000, 20002000, "mock-channel".into()).unwrap();
    let token = p.preview(Proposal::Qq { channel }).unwrap()["token"].as_str().unwrap().into();
    p.apply(Action::Confirm { token }).unwrap();
    mode(&p, "standard");
    (dir, p)
}

fn mode(p: &Project, mode: &str) {
    let revision = p.view().unwrap().qq_revision();
    let options = QqOptions { mode: mode.into(), dialogue: true, quiet_start: 0, quiet_end: 0, ..Default::default() };
    p.apply(Action::QqOptions { options, revision }).unwrap();
}
fn update(p: &Project, units: Vec<WorkUnit>) -> Arc<Book> {
    cognition_store::save(&p.directory, KEY, &snap(units)).unwrap();
    p.refresh().unwrap();
    p.view().unwrap()
}
fn edit(p: &Project, operation: &str, value: &str) -> Action {
    serde_json::from_value(json!({"kind":"qqWatch","operation":operation,"value":value,"revision":p.view().unwrap().watch_revision()})).unwrap()
}
fn owner() -> Identity {
    Identity { application: "10001000".into(), sender: "20002000".into(), conversation: "20002000".into(), private: true }
}
fn session() -> Session {
    Session::confirm(KEY, owner()).unwrap()
}

fn query(p: &Project, s: &mut Session, text: &str) -> String {
    let b = p.view().unwrap();
    let now = Utc::now();
    s.recheck(p, &b, now);
    let reply = s.reply(&owner(), &b, text, now).unwrap();
    let Some(edit) = s.edit.take() else {
        return reply;
    };
    assert!(reply.is_empty());
    p.commit_watch(&b, edit, nonce()).unwrap().1
}
fn only(b: &Book) -> &Watch {
    assert_eq!(b.qq_watches.entries.len(), 1);
    &b.qq_watches.entries[0]
}

#[test]
fn binding_scope_optimistic_edits_and_no_plaintext_on_disk() {
    let (_dir, p) = setup(vec![unit(1, "private/path.ts")]);
    let stale = edit(&p, "add", "离线运行");
    p.apply(edit(&p, "add", "希望你记录一下我的内部项目代号清风的用户数据上传情况")).unwrap();
    assert!(p.apply(stale).is_err());
    for invalid in ["", "我的新想法", "关注上传 sk-never", "关注上传\n取消关注 G001", "不要关注上传", "关注离线 https://invalid"]
    {
        assert!(p.apply(edit(&p, "add", invalid)).is_err(), "{invalid}");
    }
    let wire = fs::read_to_string(p.directory.join(STORE)).unwrap();
    assert!(!contains_any(&wire, &["清风", "private/path", "sk-never", "用户数据上传情况", "mock-channel"]));
    let view = p.status(false).unwrap();
    let row = &view["qq"]["watches"][0];
    assert_eq!(row["code"], "G001");
    assert_eq!(row["title"], "用户数据上传");
    assert!(row["updatedAt"].is_null());
    let old = edit(&p, "remove", "G001");
    let mut local = Session::confirm(KEY, Identity::desktop()).unwrap();
    assert!(local.reply(&Identity::desktop(), &p.view().unwrap(), "取消关注 G001", Utc::now()).unwrap().contains("不会修改"));
    assert!(local.edit.is_none());
    let mut s = session();
    assert!(s.reply(&Identity::desktop(), &p.view().unwrap(), "关注离线", Utc::now()).is_none());
    assert!(s.edit.is_none());
    let before = p.view().unwrap();
    s.reply(&owner(), &before, "关注离线", Utc::now()).unwrap();
    p.apply(Action::DisableQq).unwrap();
    assert!(p.commit_watch(&before, s.edit.take().unwrap(), nonce()).is_err());
    assert!(p.view().unwrap().qq_watches.empty());
    assert!(p.apply(old).is_err());
    assert!(!fs::read_to_string(p.directory.join(STORE)).unwrap().contains("qqWatches"));
}

#[test]
fn command_receipts_upgrade_old_lists_are_bounded_and_clear_on_unbind() {
    let (_dir, p) = setup(vec![]);
    p.apply(edit(&p, "add", "Redis")).unwrap();
    let wire = fs::read_to_string(p.directory.join(STORE)).unwrap();
    assert!(!wire.contains("\"receipts\""));
    let p = Project::new(KEY.into(), p.directory.clone());
    p.refresh().unwrap();
    let mut full = (*p.view().unwrap()).clone();
    assert_eq!(only(&full).code(), "G001");
    full.qq_watches.receipts = (0..RECENT_MESSAGES).map(|i| format!("{i:032x}")).collect();
    p.save(full).unwrap();
    let receipt = nonce();
    let (saved, _) = p.commit_watch(&p.view().unwrap(), Edit::Pause("G001".into()), receipt.clone()).unwrap();
    assert_eq!(saved.qq_watches.receipts.len(), RECENT_MESSAGES);
    assert!(!saved.qq_watches.received(&"0".repeat(32)));
    assert!(saved.qq_watches.received(&receipt));
    assert!(p.commit_watch(&saved, Edit::Resume("G001".into()), receipt).is_err());
    assert!(only(&p.view().unwrap()).paused);
    p.apply(Action::DisableQq).unwrap();
    assert!(!fs::read_to_string(p.directory.join(STORE)).unwrap().contains("qqWatches"));
}

#[test]
fn natural_watches_have_a_stable_code_and_never_mutate_when_quoted_code_is_wrong() {
    let (_dir, p) = setup(vec![unit(1, "session.ts")]);
    let mut s = session();
    for (text, expected) in [
        ("以后凡是涉及用户数据上传的改动都告诉我。", "用户数据上传"),
        ("这个项目必须支持离线使用，后续注意有没有破坏这个要求。", "离线运行"),
        ("帮我关注支付失败自动重试", "支付失败重试"),
        ("请关注 Redis 故障", "Redis 可用性"),
    ] {
        let reply = query(&p, &mut s, text);
        assert!(reply.contains("已关注") && reply.contains(expected), "{reply}");
    }
    assert!(query(&p, &mut s, "关注 Redis").contains("已在"));
    assert!(query(&p, &mut s, "问 X998 帮我记住这个问题").contains("有效"));
    assert!(query(&p, &mut s, "关注列表").contains("4 项"));
    assert!(query(&p, &mut s, "取消关注 G002").contains("已取消"));
    assert!(query(&p, &mut s, "关注 G002").contains("已变化"));
    assert!(query(&p, &mut s, "关注离线使用").contains("G005"));
    assert!(query(&p, &mut s, "关注 g005").contains("等待新证据"));
    assert!(query(&p, &mut s, "怎么验证").contains("断网"));
    assert!(query(&p, &mut s, "暂停关注 G005").contains("已暂停"));
    assert!(query(&p, &mut s, "恢复关注 G005").contains("已恢复"));
    assert_eq!(p.view().unwrap().qq_watches.entries.len(), 4);
}

#[test]
fn explicit_add_never_replays_history_and_pause_skips_the_gap_even_after_restart() {
    let a = unit(1, "private/redis.ts");
    let (_dir, p) = setup(vec![a.clone()]);
    p.apply(edit(&p, "add", "Redis 故障")).unwrap();
    let before = update(&p, vec![a.clone()]);
    assert!(only(&before).update.is_none());
    let b = unit(2, "private/RedisClient.ts");
    let current = update(&p, vec![a.clone(), b.clone()]);
    let row = only(&current);
    assert_eq!(row.update.as_ref().unwrap().reason, Reason::RelatedFile);
    let plan = batch(&p, &current, Utc::now());
    assert_eq!(plan.items.iter().filter(|e| e.category == "关注进展").count(), 1);
    super::super::push::claim(&p, &current, plan.receipt.as_ref().unwrap()).unwrap();
    let restarted = Project::new(KEY.into(), p.directory.clone());
    restarted.refresh().unwrap();
    let restored = restarted.view().unwrap();
    assert!(batch(&restarted, &restored, Utc::now()).items.iter().all(|e| e.category != "关注进展"));
    assert_eq!(only(&restored).code(), row.code());
    restarted.apply(edit(&restarted, "pause", "G001")).unwrap();
    let c = unit(3, "private/redis.ts");
    let paused = update(&restarted, vec![a.clone(), b.clone(), c.clone()]);
    assert!(paused.qq_alerts.iter().all(|e| e.category != "关注进展"));
    assert_eq!(only(&paused).update.as_ref().unwrap().unit, b.id);
    restarted.apply(edit(&restarted, "resume", "G001")).unwrap();
    let resumed = update(&restarted, vec![a.clone(), b.clone(), c.clone()]);
    assert!(resumed.qq_alerts.iter().all(|e| e.category != "关注进展"));
    let d = unit(4, "private/redis.ts");
    let new = update(&restarted, vec![a, b, c, d.clone()]);
    assert_eq!(only(&new).update.as_ref().unwrap().unit, d.id);
    assert!(batch(&restarted, &new, Utc::now()).items.iter().any(|e| e.category == "关注进展"));
    restarted.apply(edit(&restarted, "remove", "G001")).unwrap();
    let final_book = restarted.view().unwrap();
    assert!(final_book.qq_alerts.iter().all(|e| e.category != "关注进展"));
}

#[test]
fn named_checks_are_distinct_from_test_files_and_unrelated_or_hidden_turns() {
    let one = unit(1, "main.rs");
    let (_dir, p) = setup(vec![one.clone()]);
    let mut s = session();
    assert!(query(&p, &mut s, "关注支付失败自动重试").contains("已关注"));
    let mut unrelated = unit(2, "logic/retry.rs");
    add_check(&mut unrelated, TestStatus::Passed);
    let mut learning = unit(3, "tests/payment_retry.rs");
    learning.mode = WorkUnitMode::Learning;
    let b = update(&p, vec![one.clone(), unrelated.clone(), learning.clone()]);
    assert!(only(&b).update.is_none());
    let change = unit(4, "tests/payment_retry.rs");
    let mut series = vec![one, unrelated, learning, change];
    let b = update(&p, series.clone());
    assert!(!only(&b).status().contains("通过"));
    let mut checked = unit(5, "");
    add_check(&mut checked, TestStatus::Passed);
    checked.tests[0].name = "cargo test payment_retry".into();
    series.push(checked);
    let b = update(&p, series);
    assert_eq!(only(&b).update.as_ref().unwrap().reason, Reason::NamedPass);
    assert!(only(&b).summary().contains("尚不能确定"));
    assert!(!query(&p, &mut s, "关注 G001").contains("payment_retry"));
    assert!(query(&p, &mut s, "现在呢").contains("相关检查通过"));
}

#[test]
fn same_second_changes_coalesce_and_disabled_push_never_backfills() {
    let a = unit(1, "src/main.rs");
    let (_dir, p) = setup(vec![a.clone()]);
    mode(&p, "off");
    p.apply(edit(&p, "add", "用户数据上传")).unwrap();
    let mut b = unit(2, "private/upload.ts");
    b.end_at = a.end_at;
    let latest = update(&p, vec![a.clone(), b.clone()]);
    assert_eq!(only(&latest).update.as_ref().unwrap().unit, b.id);
    assert!(batch(&p, &latest, Utc::now()).items.is_empty());
    mode(&p, "standard");
    let current = p.view().unwrap();
    assert!(!batch(&p, &current, Utc::now()).items.iter().any(|e| e.category == "关注进展"));
    let mut c = unit(3, "private/upload.ts");
    c.end_at += 3600;
    let visible = update(&p, vec![a.clone(), b.clone(), c.clone()]);
    let first = batch(&p, &visible, Utc::now());
    assert!(first.items.iter().any(|e| e.category == "关注进展"));
    super::super::push::claim(&p, &visible, first.receipt.as_ref().unwrap()).unwrap();
    let mut d = unit(4, "private/upload.ts");
    d.end_at += 3600;
    let updated = update(&p, vec![a, b, c, d.clone()]);
    assert_eq!(only(&updated).update.as_ref().unwrap().unit, d.id);
    assert!(batch(&p, &updated, Utc::now()).items.iter().all(|e| e.category != "关注进展"));
}

#[test]
fn a_watch_respects_quiet_hours_and_the_projects_daily_boundary() {
    let a = unit(1, "src/app.rs");
    let (_dir, p) = setup(vec![a.clone()]);
    p.apply(edit(&p, "add", "离线运行")).unwrap();
    let mut b = (*update(&p, vec![a, unit(2, "client/offline.ts")])).clone();
    let now = Time::from_timestamp(1_800_000_000, 0).unwrap();
    b.preferences.timezone = "UTC".into();
    b.qq_options.mode = "quiet".into();
    b.qq_options.daily_hour = 10;
    b.qq_options.quiet_start = 22;
    b.qq_options.quiet_end = 11;
    let start = now.date_naive().and_hms_opt(9, 0, 0).unwrap().and_utc();
    let after = start + chrono::Duration::hours(2);
    let mut initial = b.clone();
    initial.qq_alerts.clear();
    b.qq_receipt = Some(super::super::Receipt::at(&initial, start));
    assert!(batch(&p, &b, start).items.is_empty());
    assert!(batch(&p, &b, start + chrono::Duration::hours(1)).items.is_empty());
    let result = batch(&p, &b, after);
    assert_eq!(result.items.iter().filter(|e| e.category == "关注进展").count(), 1);
    b.qq_receipt = result.receipt;
    assert!(batch(&p, &b, after + chrono::Duration::days(1)).items.is_empty());
}

#[test]
fn a_newly_linked_project_can_set_expectations_before_the_first_turn() {
    let dir = tempfile::tempdir().unwrap();
    let p = Project::new(KEY.into(), dir.path().to_owned());
    p.refresh().unwrap();
    let channel = Channel::seal(KEY, 3001, 10001000, 20002000, "mock-channel".into()).unwrap();
    let token = p.preview(Proposal::Qq { channel }).unwrap()["token"].as_str().unwrap().into();
    p.apply(Action::Confirm { token }).unwrap();
    p.apply(edit(&p, "add", "支付重试")).unwrap();
    let first = update(&p, vec![unit(1, "payment/retry.ts")]);
    assert_eq!(only(&first).status(), "需要复查");
    assert!(batch(&p, &first, Utc::now()).items.is_empty());
}

#[test]
fn a_queued_resume_uses_the_newest_turn_without_replaying_it() {
    let first = unit(1, "main.ts");
    let (_dir, p) = setup(vec![first.clone()]);
    let mut s = session();
    assert!(query(&p, &mut s, "关注 Redis").contains("G001"));
    assert!(query(&p, &mut s, "暂停关注 G001").contains("已暂停"));
    let before = p.view().unwrap();
    s.reply(&owner(), &before, "恢复关注 G001", Utc::now()).unwrap();

    // A scheduled refresh wins the writer lock after parsing but before saving.
    let gap = unit(2, "redis.ts");
    let refreshed = update(&p, vec![first.clone(), gap.clone()]);
    assert!(before.items != refreshed.items);
    let (saved, reply) = p.commit_watch(&before, s.edit.take().unwrap(), nonce()).unwrap();
    assert!(reply.contains("已恢复") && !only(&saved).paused);
    assert!(saved.items == refreshed.items && batch(&p, &saved, Utc::now()).items.is_empty());
    assert_eq!(only(&saved).cursor.as_ref().unwrap().unit, gap.id);
    let latest = update(&p, vec![first, gap, unit(3, "redis.ts")]);
    assert_eq!(batch(&p, &latest, Utc::now()).items.iter().filter(|e| e.category == "关注进展").count(), 1);
}

#[test]
fn watch_edits_still_require_the_original_grant_and_any_referenced_brief() {
    let first = unit(1, "login.ts");
    let (_dir, p) = setup(vec![first.clone()]);
    let before = p.view().unwrap();
    let after = update(&p, vec![first.clone(), unit(2, "other.ts")]);
    let from_detail = Edit::Add(Kind::Login, Some(first.id));
    assert!(p.commit_watch(&before, from_detail, nonce()).is_err());
    mode(&p, "standard"); // Even identical options issue a new grant.
    assert!(p.commit_watch(&after, Edit::Add(Kind::Redis, None), nonce()).is_err());
    assert!(p.view().unwrap().qq_watches.entries.is_empty());
}

#[test]
fn a_stale_message_does_not_override_a_newer_watch_list() {
    let (_dir, p) = setup(vec![unit(1, "local.ts")]);
    let mut s = session();
    let original = p.view().unwrap();
    assert!(s.reply(&owner(), &original, "关注数据上传", Utc::now()).is_some());
    p.apply(edit(&p, "add", "支付重试")).unwrap();
    assert!(p.commit_watch(&original, s.edit.take().unwrap(), nonce()).is_err());
    let b = p.view().unwrap();
    assert_eq!(only(&b).kind, Kind::PaymentRetry);
    let mut invalid = (*b).clone();
    invalid.qq_watches.entries[0].paths.insert("internal/path.ts".into());
    assert!(!invalid.valid(KEY));
    let mut invalid = (*b).clone();
    invalid.qq_watches.entries.push(only(&b).clone());
    assert!(!invalid.valid(KEY));
    for s in ["登录性能", "登录流程", "数据上传", "离线运行", "Redis", "支付流程", "权限", "性能", "重试", "数据库", "依赖"]
    {
        p.apply(edit(&p, "add", s)).unwrap();
    }
    assert!(p.apply(edit(&p, "add", "项目检查")).is_err());
    assert_eq!(p.view().unwrap().qq_watches.entries.len(), LIMIT);
}
