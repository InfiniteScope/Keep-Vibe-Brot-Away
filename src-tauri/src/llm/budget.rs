//! 每日 LLM 调用预算:默认 80 次/日,超限进入"攒批"降级
//! (门控通过的项暂存 core.pending_batch,额度恢复后由维护任务补发分析)。

use crate::prelude::*;

use crate::state::{DailyBudget, local_date};

/// 预算耗尽的专用错误前缀(上层据此判定"进入攒批"而非普通失败)
pub const BUDGET_EXCEEDED_PREFIX: &str = "[budget-exceeded]";
const UNREADABLE: &str = "无法核实今日用量，已暂停模型分析。请检查本机日期和 budget.json。";
const UNWRITABLE: &str = "上次用量未能保存，已取消该请求。请检查数据目录的写入权限后重试。";
pub(crate) const BATCH_UNSAVED: &str = "暂存记录尚未写入磁盘，退出后可能丢失。请检查 batch.json 和数据目录的写入权限。";
const BATCH_FULL: &str = "暂存队列已满，本次请求未能暂存。请先处理已有卡片。";
const BATCH_CONFLICT: &str = "同一请求已有暂存结果或正在补发。已保留原记录，本次结果未另存。";

pub(crate) fn storage_error(reason: &str) -> Option<&'static str> {
    [UNREADABLE, UNWRITABLE, BATCH_UNSAVED, BATCH_FULL, BATCH_CONFLICT, crate::state::lease::UNAVAILABLE].into_iter().find(|&s| s == reason)
}

pub(crate) fn deferred(reason: &str) -> bool {
    reason == BUDGET_EXCEEDED_PREFIX || storage_error(reason).is_some()
}

/// 攒批上限与保鲜期
pub const BATCH_MAX: usize = 20;
pub const BATCH_TTL_SECS: i64 = 24 * 3600;

/// 跨日归零预算。检查新请求与后台攒批必须共用这一入口，否则没有新事件时
/// 攒批会因日期不等而永久停住，无法在次日自动恢复。
fn roll_budget_to_today(core: &mut Core) {
    if core.budget.date != local_date() {
        core.budget = DailyBudget::default();
        core.budget_toast_shown = false;
        core.pending_batch.retain(BatchItem::fresh(now_ts()));
    }
}

// Refresh while holding the core lock, including after an external repair.
// A stale copy cannot refund this process's already reserved requests.
pub(crate) fn refresh(core: &mut Core, dir: &Path) -> Result<(), &'static str> {
    roll_budget_to_today(core);
    let Some(bytes) = store::read_bytes(&dir.join("budget.json")).map_err(|_| UNREADABLE)? else { return Ok(()) };
    let saved: DailyBudget = serde_json::from_slice(&bytes).map_err(|_| UNREADABLE)?;
    let date = saved.date.parse::<chrono::NaiveDate>().map_err(|_| UNREADABLE)?;
    reject_if!(date.to_string() != saved.date || saved.date > core.budget.date, UNREADABLE);
    if saved.date == core.budget.date {
        core.budget.used = core.budget.used.max(saved.used);
        core.budget.rejected = core.budget.rejected.max(saved.rejected);
    }
    Ok(())
}

fn charge(core: &mut Core, dir: &Path) -> Result<bool, &'static str> {
    refresh(core, dir)?;
    core.stats.roll_to_today();
    let granted = core.budget.used < core.settings.daily_budget;
    let mut next = core.budget.clone();
    next.used += u64::from(granted);
    next.rejected = next.rejected.saturating_add(u64::from(!granted));
    core.budget_write_failed = crate::state::write_json(dir.join("budget.json"), &next).is_err();
    reject_if!(core.budget_write_failed, UNWRITABLE);
    core.budget = next;
    Ok(granted)
}

#[cfg(test)]
pub(crate) fn test_charge(core: &mut Core, dir: &Path) -> bool {
    charge(core, dir).unwrap()
}

/// Reserve budget only after checking configuration. Commit both daily counters
/// and the one-shot notification flag under the same lock, then notify outside it.
pub(crate) fn admit(state: &Arc<AppState>) -> Result<super::Config, String> {
    let cfg = super::config_checked(state)?;
    let mut core = state.core.lock();
    let granted = charge(&mut core, state.profile()?)?;
    return_if!(granted, Ok(cfg));
    if !std::mem::replace(&mut core.budget_toast_shown, true) {
        drop(core);
        state.notify("KVBA 预算已用尽", "今日 LLM 调用上限已达。进入攒批模式:只累计信号,不调用 LLM。明日自动恢复。");
    }
    Err(BUDGET_EXCEEDED_PREFIX.into())
}

/// 同项目同主题的未出稿请求只保留一次，已生成的稿件优先于未付费的请求。
fn push_batch(core: &mut Core, item: BatchItem, retry: bool) {
    let pending = &mut core.pending_batch;
    pending.retain(BatchItem::fresh(now_ts()));
    let key = project_key(&item.project_path);
    let same =
        |b: &BatchItem| b.pass.branch == item.pass.branch && b.pass.theme_hint == item.pass.theme_hint && project_key(&b.project_path) == key;
    let draft = core.batch.has_draft(&item);
    if retry || draft {
        if !draft && pending.iter().any(|b| same(b) && core.batch.has_draft(b)) {
            return;
        }
        pending.retain(|b| !same(b) || (core.batch.has_draft(b) && b.delivery_id() != item.delivery_id()));
        pending.push_front(item);
    } else if !pending.iter().chain(core.batch.active.iter()).any(same) {
        pending.push_back(item);
    }
    let limit = BATCH_MAX - usize::from(core.batch.active.is_some());
    while pending.len() > limit {
        let oldest = pending.iter().position(|b| !core.batch.has_draft(b)).unwrap_or(limit);
        pending.remove(oldest);
    }
}

// Check quota and reserve exactly one item under the same lock. Different
// projects and themes may have the same (second-resolution) timestamp.
fn reserve(core: &mut Core) -> Option<BatchItem> {
    roll_budget_to_today(core);
    let now = now_ts();
    core.pending_batch.retain(BatchItem::fresh(now));
    let eligible = !core.settings.paused
        && core.batch.active.is_none()
        && !core.card_files.retry_blocked()
        && core.pending().count() < crate::queue::MAX_PENDING
        && core.last_card_at.is_none_or(|t| now.saturating_sub(t) >= crate::gate::LAST_CARD_WINDOW_SECS);
    return_if!(!eligible, None);
    if let Some(i) = core.pending_batch.iter().position(|item| core.batch.has_draft(item)) {
        return core.pending_batch.remove(i);
    }
    (core.budget.used < core.settings.daily_budget).then(|| core.pending_batch.pop_front()).flatten()
}

fn keep_draft(outcome: queue::InsertOutcome) -> bool {
    matches!(outcome, queue::InsertOutcome::StorageFailed | queue::InsertOutcome::QueueFull)
}

impl BatchItem {
    queries! { pub(crate) fresh(now: i64) -> impl Fn(&Self) -> bool = move |b| now.saturating_sub(b.created_at) < BATCH_TTL_SECS; }

    // Immediate and deferred cards share one provider lookup and one quota
    // reservation. A raced retry keeps its original position and timestamp.
    pub(crate) async fn deliver(self, state: &Arc<AppState>, retry: bool) -> Result<(crate::queue::InsertOutcome, bool), String> {
        if state.core.lock().card_files.retry_blocked() {
            if !retry {
                self.defer(&mut state.core.lock(), state.profile()?, None)?;
            }
            return Ok((queue::InsertOutcome::StorageFailed, false));
        }
        let prepared = retry.then(|| state.core.lock().batch.prepared(&self)).flatten();
        let analysis = if let Some(draft) = prepared {
            draft
        } else {
            let analysis = match admit(state) {
                Ok(cfg) => super::analyze(state, cfg, &self.pass, &self.project_path).await?,
                Err(e) if retry => return Err(e),
                Err(e) if deferred(&e) => {
                    self.defer(&mut state.core.lock(), state.profile()?, None)?;
                    return Err(e);
                }
                Err(_) => super::AnalysisOut::fallback(&self.pass, &self.project_path),
            };
            if retry {
                // The queue can fill while the model is running. Keep the
                // normalized response for the next slot, including on disk.
                let mut core = state.core.lock();
                core.batch.stage(&self, &analysis);
                crate::state::save_batch(state.profile()?, &mut core)?;
            }
            analysis
        };
        let model = analysis.from_llm;
        let id = retry.then(|| self.delivery_id());
        let outcome = queue::push_analysis(state, analysis.clone(), self.ref_event_id.clone(), id);
        if !retry && keep_draft(outcome) {
            self.defer(&mut state.core.lock(), state.profile()?, Some(&analysis))?;
        }
        Ok((outcome, model))
    }

    fn defer(self, core: &mut Core, dir: &Path, draft: Option<&AnalysisOut>) -> Result<(), &'static str> {
        // Never silently evict a saved draft or the slot of an in-flight request.
        let fresh = BatchItem::fresh(now_ts());
        let protected = core.pending_batch.iter().filter(|b| fresh(b) && core.batch.has_draft(b)).count();
        reject_if!(protected + usize::from(core.batch.active.is_some()) >= BATCH_MAX, BATCH_FULL);
        if let Some(analysis) = draft {
            // Two immediate requests for the same event can finish in the same second.
            let active = core.batch.active.as_ref().is_some_and(|b| b.delivery_id() == self.delivery_id());
            reject_if!(active || core.batch.has_draft(&self), BATCH_CONFLICT);
            core.batch.stage(&self, analysis);
        }
        push_batch(core, self, false);
        // A failed commit may still need recovery. Never start another
        // card write, reset its warning, or spend another slot here.
        crate::state::save_batch(dir, core)
    }
}

fn finish_retry(core: &mut Core, dir: &Path, outcome: &Result<(queue::InsertOutcome, bool), String>) {
    let Some(item) = core.batch.active.take() else { return };
    let retry = match outcome {
        Ok((status, _)) => keep_draft(*status),
        Err(reason) => deferred(reason),
    };
    if retry {
        push_batch(core, item, true);
    }
    let _ = crate::state::save_batch(dir, core);
}

pub fn try_drain_batch(state: &Arc<AppState>) {
    let item = {
        let mut core = state.core.lock();
        return_if!(core.pending_batch.is_empty());
        let Ok(dir) = state.profile() else { return };
        return_if!(refresh(&mut core, dir).is_err() || crate::state::save_batch(dir, &mut core).is_err());
        let Some(item) = reserve(&mut core) else { return };
        core.batch.active = Some(item.clone());
        item
    };
    let state = state.clone();
    spawn(async move {
        let theme = item.pass.theme_hint.clone();
        let outcome = item.deliver(&state, true).await;
        #[cfg(test)]
        if matches!(outcome, Ok((queue::InsertOutcome::Inserted, _))) {
            crate::state::process_tests::checkpoint(&state.data_dir.join("batch.json"), "delivered");
        }
        let Ok(dir) = state.profile() else { return log::warn!("暂存目录无法确认，停止自动补发。") };
        finish_retry(&mut state.core.lock(), dir, &outcome);
        match outcome {
            Ok((queue::InsertOutcome::StorageFailed, _)) => log::warn!("卡片未能保存，已暂停自动补发。"),
            Ok((queue::InsertOutcome::QueueFull, _)) => log::info!("队列已满，保留已生成的卡片等待补发。"),
            Ok((outcome, model)) => {
                log::info!("攒批消费 {outcome:?}，主题 {theme}，出稿 {}", if model { "LLM" } else { "模板兜底" })
            }
            Err(e) if deferred(&e) => (),
            Err(e) => log::warn!("攒批消费失败，丢弃该项。{e}"),
        }
    });
}

records! { output
    /// `budget_info` 的响应契约(与前端 lib/types.ts 的 BudgetInfo 一一对应)
    pub struct BudgetInfo { pub used: u64, pub limit: u64, pub rejected: u64, pub warning: Option<&'static str> }
}

// 设置面板查询:今日已用 / 上限 / 被拒次数
state_command!(budget_info -> BudgetInfo, |state| {
    let mut core = state.core.lock();
    let warning = state.profile().and_then(|dir| refresh(&mut core, dir)).err().or(core.budget_write_failed.then_some(UNWRITABLE));
    BudgetInfo { used: core.budget.used, limit: core.settings.daily_budget, rejected: core.budget.rejected, warning }
});

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;

    #[test]
    fn a_broken_budget_is_not_a_fresh_allowance() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let path = dir.join("budget.json");
        for raw in [r#"{"date":"today","used":3}"#, r#"{"date":"2002-02-31","used":1}"#, r#"{"date":"9999-01-01","used":3}"#, "{"] {
            fs::write(&path, raw).unwrap();
            let (mut core, _) = crate::state::load_persisted(dir).unwrap();
            save_core_locked(dir, &mut core);
            assert_eq!(fs::read_to_string(&path).unwrap(), raw);
            assert!(charge(&mut core, dir).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), raw);
        }
    }

    #[test]
    fn a_failed_budget_write_cannot_authorize_an_untracked_request() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("missing");
        let mut core = Core::empty(Settings { daily_budget: 1, ..Default::default() });
        assert!(charge(&mut core, &dir).is_err());
        assert_eq!(core.budget.used, 0);
        fs::create_dir(&dir).unwrap();
        assert_eq!(charge(&mut core, &dir), Ok(true));
        let (mut restart, _) = crate::state::load_persisted(&dir).unwrap();
        restart.settings.daily_budget = 1;
        assert_eq!(charge(&mut restart, &dir), Ok(false));
        assert_eq!((restart.budget.used, restart.budget.rejected), (1, 1));
    }

    #[test]
    fn one_shared_daily_limit_survives_parallel_consumers_and_a_restart() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let mut setup = Core::empty(Settings { daily_budget: 7, ..Default::default() });
        crate::state::write_json(dir.join("budget.json"), &json!({"date":"2000-01-01","used":90})).unwrap();
        refresh(&mut setup, dir).unwrap();
        let core = Mutex::new(setup);
        let granted = std::thread::scope(|scope| {
            let workers = (0..4).map(|_| scope.spawn(|| (0..6).filter(|_| charge(&mut core.lock(), dir).unwrap()).count())).collect_vec();
            workers.into_iter().map(|w| w.join().unwrap()).sum::<usize>()
        });
        assert_eq!(granted, 7);
        let (restart, _) = crate::state::load_persisted(dir).unwrap();
        assert_eq!((restart.budget.used, restart.budget.rejected), (7, 17));
    }

    #[test]
    fn budget_refresh_never_reopens_spent_slots_or_discards_a_repair() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let path = dir.join("budget.json");
        let mut core = Core::empty(Settings { daily_budget: 4, ..Default::default() });
        assert_eq!(charge(&mut core, dir), Ok(true));
        fs::write(&path, b"{").unwrap();
        assert!(charge(&mut core, dir).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"{");
        crate::state::write_json(&path, &json!({"date":local_date(),"used":3})).unwrap();
        assert_eq!(charge(&mut core, dir), Ok(true));
        assert_eq!(core.budget.used, 4);
        crate::state::write_json(&path, &json!({"date":local_date(),"used":2,"rejected":u64::MAX})).unwrap();
        assert_eq!(charge(&mut core, dir), Ok(false));
        assert_eq!((core.budget.used, core.budget.rejected), (4, u64::MAX));
    }

    #[test]
    fn an_unreadable_card_queue_defers_paid_retries_until_a_clean_restart() {
        let work = tempfile::tempdir().unwrap();
        let dir = work.path();
        fs::write(dir.join("queue.json"), b"[{").unwrap();
        let (mut core, _) = crate::state::load_persisted(dir).unwrap();
        let pass = GatePass { branch: gate::Branch::Review, score: 80, p0: false, theme_hint: "retry".into(), reason: String::new() };
        let item = BatchItem { pass, project_path: "app".into(), ref_event_id: "event".into(), created_at: now_ts() };
        push_batch(&mut core, item, true);
        crate::state::save_batch(dir, &mut core).unwrap();
        assert!(reserve(&mut core).is_none());
        assert_eq!(fs::read(dir.join("queue.json")).unwrap(), b"[{");
        fs::write(dir.join("queue.json"), b"[]").unwrap();
        let (mut restored, _) = crate::state::load_persisted(dir).unwrap();
        assert_eq!(reserve(&mut restored).unwrap().ref_event_id, "event");
        assert!(reserve(&mut restored).is_none());
    }

    #[test]
    fn paid_results_survive_theme_deduplication_and_can_bypass_an_unpaid_head() {
        let mut core = Core::empty(Settings::default());
        core.budget.used = core.settings.daily_budget;
        let make = |id: &str, theme: &str| BatchItem {
            pass: GatePass { branch: gate::Branch::Review, score: 80, p0: false, theme_hint: theme.into(), reason: String::new() },
            project_path: "app".into(),
            ref_event_id: id.into(),
            created_at: now_ts(),
        };
        push_batch(&mut core, make("old", "topic"), false);
        let paid = make("new", "topic");
        core.batch.stage(&paid, &AnalysisOut { text: "fresh".into(), from_llm: true, ..Default::default() });
        push_batch(&mut core, paid, false);
        push_batch(&mut core, make("retry", "another"), true);
        assert_eq!(core.pending_batch.len(), 2);
        assert_eq!(core.pending_batch[0].ref_event_id, "retry");
        let paid = reserve(&mut core).unwrap();
        assert_eq!(paid.ref_event_id, "new");
        assert_eq!(core.batch.prepared(&paid).unwrap().text, "fresh");
        assert!(reserve(&mut core).is_none());
        assert_eq!(core.pending_batch[0].ref_event_id, "retry");
    }

    #[test]
    fn a_full_queue_after_analysis_keeps_the_draft_and_does_not_need_a_second_slot() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        crate::settings::save_settings(dir, &Settings { daily_budget: 1, ..Default::default() }).unwrap();
        let (mut core, _) = crate::state::load_persisted(dir).unwrap();
        let pass = GatePass { branch: gate::Branch::Review, score: 80, p0: false, theme_hint: "review".into(), reason: String::new() };
        let item = BatchItem { pass, project_path: "app".into(), ref_event_id: "event".into(), created_at: now_ts() };
        push_batch(&mut core, item, false);
        let item = reserve(&mut core).unwrap();
        core.batch.active = Some(item.clone());
        assert!(charge(&mut core, dir).unwrap());
        let draft = AnalysisOut { text: "first response".into(), from_llm: true, project_path: Some("foreign".into()), ..Default::default() };
        core.batch.stage(&item, &draft);
        core.queue.extend((0..MAX_PENDING).map(|n| Card { id: n.to_string(), status: "pending".into(), ..Default::default() }));
        finish_retry(&mut core, dir, &Ok((queue::InsertOutcome::QueueFull, true)));
        assert!(reserve(&mut core).is_none());
        let (mut core, _) = crate::state::load_persisted(dir).unwrap();
        assert_eq!((core.budget.used, core.budget.rejected), (1, 0));
        let retry = reserve(&mut core).unwrap();
        assert_eq!(retry.delivery_id(), item.delivery_id());
        let saved = core.batch.prepared(&retry).unwrap();
        assert_eq!(saved.text, "first response");
        assert!(saved.from_llm);
        assert_eq!(saved.project_path.as_deref(), Some("app"));
        core.batch.active = Some(retry);
        finish_retry(&mut core, dir, &Ok((queue::InsertOutcome::Inserted, true)));
        assert!(crate::state::load_persisted(dir).unwrap().0.pending_batch.is_empty());
    }

    #[test]
    fn immediate_draft_survives_a_full_queue_and_a_restart_at_the_budget_limit() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        crate::settings::save_settings(dir, &Settings { daily_budget: 1, ..Default::default() }).unwrap();
        let (mut core, _) = crate::state::load_persisted(dir).unwrap();
        let pass = GatePass { branch: gate::Branch::Review, score: 80, p0: false, theme_hint: "review".into(), reason: String::new() };
        let item = BatchItem { pass, project_path: "app".into(), ref_event_id: "event".into(), created_at: now_ts() };
        assert!(charge(&mut core, dir).unwrap());
        core.queue.extend((0..MAX_PENDING).map(|n| Card { id: n.to_string(), status: "pending".into(), ..Default::default() }));
        let draft = AnalysisOut { text: "first response".into(), from_llm: true, ..Default::default() };
        let card = Card { id: "late".into(), status: "pending".into(), text: draft.text.clone(), ..Default::default() };
        let outcome = queue::insert_card(&mut core, card, &|_, _| panic!("queue full"));
        assert_eq!(outcome, queue::InsertOutcome::QueueFull);
        assert!(keep_draft(outcome));
        item.clone().defer(&mut core, dir, Some(&draft)).unwrap();
        assert!(reserve(&mut core).is_none());

        let competing = AnalysisOut { text: "second response".into(), ..draft };
        assert_eq!(item.clone().defer(&mut core, dir, Some(&competing)), Err(BATCH_CONFLICT));
        let (mut core, _) = crate::state::load_persisted(dir).unwrap();
        assert_eq!(core.pending_batch.len(), 1);
        let retry = reserve(&mut core).unwrap();
        assert_eq!(retry.delivery_id(), item.delivery_id());
        let saved = core.batch.prepared(&retry).unwrap();
        assert!(saved.from_llm);
        assert_eq!(saved.text, "first response");
        assert_eq!((core.budget.used, core.budget.rejected), (1, 0));
    }

    #[test]
    fn a_full_batch_never_claims_to_save_an_item_by_discarding_an_existing_draft() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let mut core = Core::empty(Settings::default());
        let item = |i: usize| BatchItem {
            pass: GatePass { branch: gate::Branch::Review, score: 80, p0: false, theme_hint: "theme".into(), reason: String::new() },
            project_path: "app".into(),
            ref_event_id: i.to_string(),
            created_at: now_ts(),
        };
        let draft = AnalysisOut { text: "prepared".into(), from_llm: true, ..Default::default() };
        for i in 0..BATCH_MAX {
            let request = item(i);
            core.batch.stage(&request, &draft);
            push_batch(&mut core, request, false);
        }
        crate::state::save_batch(dir, &mut core).unwrap();
        let path = dir.join("batch.json");
        let before = fs::read(&path).unwrap();
        assert_eq!(item(BATCH_MAX).defer(&mut core, dir, Some(&draft)), Err(BATCH_FULL));
        assert_eq!(item(BATCH_MAX).defer(&mut core, dir, None), Err(BATCH_FULL));
        assert_eq!(core.pending_batch.len(), BATCH_MAX);
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    #[test]
    fn an_unwritable_batch_is_reported_and_never_replaces_a_repaired_file() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let path = dir.join("batch.json");
        fs::create_dir(&path).unwrap();
        let (mut core, _) = crate::state::load_persisted(dir).unwrap();
        let pass = GatePass { branch: gate::Branch::Review, score: 80, p0: false, theme_hint: "retry".into(), reason: String::new() };
        push_batch(&mut core, BatchItem { pass, project_path: "app".into(), ref_event_id: "e".into(), created_at: now_ts() }, false);
        assert_eq!(crate::state::save_batch(dir, &mut core), Err(BATCH_UNSAVED));
        fs::remove_dir(&path).unwrap();
        fs::write(&path, b"[]").unwrap();
        assert_eq!(crate::state::save_batch(dir, &mut core), Err(BATCH_UNSAVED));
        assert_eq!(core.pending_batch.len(), 1);
        assert_eq!(fs::read(&path).unwrap(), b"[]");
    }

    #[test]
    fn same_second_is_neither_a_project_nor_an_item_id() {
        let mut core = Core::empty(Settings::default());
        let time = now_ts();
        for (id, project, theme) in [("a", "one", "t1"), ("b", "one", "t2"), ("c", "two", "t1"), ("d", "two", "t1")] {
            let pass = crate::gate::GatePass {
                branch: crate::gate::Branch::Review,
                score: 80,
                p0: false,
                theme_hint: theme.into(),
                reason: String::new(),
            };
            push_batch(&mut core, BatchItem { pass, project_path: project.into(), ref_event_id: id.into(), created_at: time }, false);
        }
        assert_eq!(core.pending_batch.len(), 3);
        core.settings.paused = true;
        assert!(reserve(&mut core).is_none());
        core.settings.paused = false;
        for id in ["a", "b", "c"] {
            assert_eq!(reserve(&mut core).unwrap().ref_event_id, id);
        }
        assert!(reserve(&mut core).is_none());
    }

    #[test]
    fn raced_retry_keeps_the_reserved_card_once_and_never_crosses_projects() {
        let mut core = Core::empty(Settings::default());
        let make = |id: &str, project: &str| BatchItem {
            pass: crate::gate::GatePass {
                branch: crate::gate::Branch::Knowledge,
                score: 10,
                p0: false,
                theme_hint: "local".into(),
                reason: String::new(),
            },
            project_path: project.into(),
            ref_event_id: id.into(),
            created_at: now_ts(),
        };
        push_batch(&mut core, make("a", "one"), false);
        let first = reserve(&mut core).unwrap();
        core.budget.used = core.settings.daily_budget;
        push_batch(&mut core, make("b", "two"), false);
        push_batch(&mut core, make("d", "one"), false);
        push_batch(&mut core, first, true);
        assert!(reserve(&mut core).is_none());
        core.budget.used = 0;
        assert_eq!(reserve(&mut core).unwrap().ref_event_id, "a");
        assert_eq!(reserve(&mut core).unwrap().ref_event_id, "b");
        assert!(reserve(&mut core).is_none());
        for id in 0..=BATCH_MAX {
            push_batch(&mut core, make("next", &id.to_string()), false);
        }
        let prior: Vec<BatchItem> = serde_json::from_value(json!(core.pending_batch)).unwrap();
        assert_eq!(prior.len(), BATCH_MAX);
        assert_eq!(prior[0].project_path, "1");
        core.pending_batch = serde_json::from_value(json!(prior)).unwrap();
        core.pending_batch[0].created_at = now_ts() - BATCH_TTL_SECS;
        assert_eq!(reserve(&mut core).unwrap().project_path, "2");
    }

    #[test]
    fn stale_budget_rolls_before_batch_drain_checks_quota() {
        let mut core = Core::empty(Settings::default());
        core.budget.date = "2000-01-01".into();
        core.budget.used = core.settings.daily_budget;
        core.budget.rejected = 7;
        core.budget_toast_shown = true;

        roll_budget_to_today(&mut core);

        assert_eq!(core.budget.date, local_date());
        assert_eq!(core.budget.used, 0);
        assert_eq!(core.budget.rejected, 0);
        assert!(!core.budget_toast_shown);
    }
}
