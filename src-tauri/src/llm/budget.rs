//! 每日 LLM 调用预算:默认 80 次/日,超限进入"攒批"降级
//! (门控通过的项暂存 core.pending_batch,额度恢复后由维护任务补发分析)。

use crate::prelude::*;

use crate::state::{DailyBudget, local_date};

/// 预算耗尽的专用错误前缀(上层据此判定"进入攒批"而非普通失败)
pub const BUDGET_EXCEEDED_PREFIX: &str = "[budget-exceeded]";
const UNREADABLE: &str = "无法核实今日用量，已暂停模型分析。请检查本机日期和 budget.json。";
const UNWRITABLE: &str = "上次用量未能保存，已取消该请求。请检查数据目录的写入权限后重试。";

pub(crate) fn storage_error(reason: &str) -> Option<&'static str> {
    [UNREADABLE, UNWRITABLE].into_iter().find(|&s| s == reason)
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

/// Reserve budget only after checking configuration. Commit both daily counters
/// and the one-shot notification flag under the same lock, then notify outside it.
pub(crate) fn admit(state: &Arc<AppState>) -> Result<super::Config, String> {
    let cfg = super::config_checked(state)?;
    let mut core = state.core.lock();
    let granted = charge(&mut core, &state.data_dir)?;
    return_if!(granted, Ok(cfg));
    if !std::mem::replace(&mut core.budget_toast_shown, true) {
        drop(core);
        state.notify("KVBA 预算已用尽", "今日 LLM 调用上限已达。进入攒批模式:只累计信号,不调用 LLM。明日自动恢复。");
    }
    Err(BUDGET_EXCEEDED_PREFIX.into())
}

/// 攒一批:登记门控通过但没调成 LLM 的项(同主题去重,超上限丢最旧)
fn push_batch(core: &mut Core, item: BatchItem, retry: bool) {
    let pending = &mut core.pending_batch;
    pending.retain(BatchItem::fresh(now_ts()));
    let key = project_key(&item.project_path);
    let same =
        |b: &BatchItem| b.pass.branch == item.pass.branch && b.pass.theme_hint == item.pass.theme_hint && project_key(&b.project_path) == key;
    if retry {
        pending.retain(|b| !same(b));
        pending.push_front(item);
        pending.truncate(BATCH_MAX);
    } else if !pending.iter().any(same) {
        push_recent(pending, item, BATCH_MAX);
    }
}

// Check quota and reserve exactly one item under the same lock. Different
// projects and themes may have the same (second-resolution) timestamp.
fn reserve(core: &mut Core) -> Option<BatchItem> {
    roll_budget_to_today(core);
    let now = now_ts();
    core.pending_batch.retain(BatchItem::fresh(now));
    let eligible = !core.settings.paused
        && core.budget.used < core.settings.daily_budget
        && core.pending().count() < crate::queue::MAX_PENDING
        && core.last_card_at.is_none_or(|t| now - t >= crate::gate::LAST_CARD_WINDOW_SECS);
    eligible.then(|| core.pending_batch.pop_front()).flatten()
}

impl BatchItem {
    queries! { pub(crate) fresh(now: i64) -> impl Fn(&Self) -> bool = move |b| now.saturating_sub(b.created_at) < BATCH_TTL_SECS; }

    // Immediate and deferred cards share one provider lookup and one quota
    // reservation. A raced retry keeps its original position and timestamp.
    pub(crate) async fn deliver(self, state: &Arc<AppState>, retry: bool) -> Result<(crate::queue::InsertOutcome, bool), String> {
        let analysis = match admit(state) {
            Ok(cfg) => super::analyze(state, cfg, &self.pass, &self.project_path).await?,
            Err(e) if deferred(&e) => {
                let mut core = state.core.lock();
                push_batch(&mut core, self, retry);
                crate::state::save_core_locked(&state.data_dir, &mut core);
                return Err(e);
            }
            Err(e) if retry => return Err(e),
            Err(_) => super::AnalysisOut::fallback(&self.pass, &self.project_path),
        };
        let model = analysis.from_llm;
        Ok((crate::queue::push_pass_card(state, analysis, self.ref_event_id), model))
    }
}

pub fn try_drain_batch(state: &Arc<AppState>) {
    let item = {
        let mut core = state.core.lock();
        return_if!(core.pending_batch.is_empty() || refresh(&mut core, &state.data_dir).is_err());
        let Some(item) = reserve(&mut core) else { return };
        item
    };
    let state = state.clone();
    spawn(async move {
        let theme = item.pass.theme_hint.clone();
        match item.deliver(&state, true).await {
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
    let warning = refresh(&mut core, &state.data_dir).err().or(core.budget_write_failed.then_some(UNWRITABLE));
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
