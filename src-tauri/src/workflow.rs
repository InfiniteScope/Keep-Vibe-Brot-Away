//! Phase 1 orchestration: boundary event -> WorkUnit -> evidence -> Insight -> capsule.

use crate::prelude::*;
use crate::workunit::{CompletedWorkUnit, git};

records! { local #[derive(Copy, PartialEq, Eq)] pub enum AutomaticRoute { WorkUnit, LegacyWatcher, AwaitBoundary } }

pub fn automatic_route(event: &NormalizedEvent) -> AutomaticRoute {
    use AutomaticRoute::*;
    return_if!(workunit::is_completion_boundary(event), WorkUnit);
    // The JSONL watcher emits tool events only.
    if event.emitter == "claude-code-watcher" { LegacyWatcher } else { AwaitBoundary }
}

// Reserve the project's position while the event is still under the ingestion
// lock. No async operation or Git I/O runs under that lock. A dropped sender
// (including cancellation) releases the next turn in the same project.
pub(crate) fn schedule_boundary(state: &Arc<AppState>, live: &mut ProjectLive, event: &NormalizedEvent) {
    let Some(turn) = workunit::aggregate_at_boundary(&live.events, &event.id) else { return };
    let (done, wait) = tokio::sync::oneshot::channel();
    let (previous, state) = (live.completion.replace(wait), state.clone());
    let local = event.emitter == crate::codex::EMITTER;
    spawn(async move {
        let _ = futures_util::future::OptionFuture::from(previous).await;
        process_completed(&state, turn, local).await;
        when!(local => emit(&state.app, "activity:changed", &()));
        drop(done);
    });
}

impl ProjectLive {
    fn record(&mut self, unit: &WorkUnit, findings: &[Insight]) -> bool {
        return_if!(self.work_units.iter().any(|u| u.id == unit.id), false);
        push_recent(&mut self.work_units, unit.clone(), workunit::WORKUNIT_KEEP);
        for i in findings {
            when!(!self.insights.iter().any(|old| old.id == i.id) => push_recent(&mut self.insights, i.clone(), crate::insight::INSIGHT_KEEP));
        }
        true
    }
}

async fn process_completed(state: &Arc<AppState>, turn: CompletedWorkUnit, local: bool) {
    let CompletedWorkUnit { project_path: path, boundary_event_id, source_events, work_unit: mut unit } = turn;
    let (key, connected) = (project_key(&path), |c: &Core| !local || c.settings.codex_project.as_deref() == Some(&path));
    let prior = if local {
        let core = state.core.lock();
        return_if!(!connected(&core));
        let previous =
            |w: &&WorkUnit| w.session_id == unit.session_id && w.end_at <= unit.start_at && (w.agent.is_empty() || w.agent == unit.agent);
        core.projects.get(&key).and_then(|p| p.work_units.iter().rfind(previous)).cloned()
    } else {
        None
    };
    let mut changes = if local { git::collect_linked(&path).await } else { git::collect(&path).await };
    if changes.files.is_empty() {
        let fallback = workunit::changes_from_events(&source_events, changes.collection_error.clone());
        when!(!fallback.files.is_empty() => changes = workunit::ChangeSet { base_ref: changes.base_ref, ..fallback });
    }
    if local {
        changes.review = Some(review::inspect(&path, &changes, prior.as_ref(), false).await.unwrap_or_else(|| {
            changes.collection_error.get_or_insert_with(|| "无法完整对比工作区和基准提交。".into());
            review::Review::default()
        }));
    }
    unit.change_set = changes;
    if local
        && prior.as_ref().is_none_or(|p| p.change_set.base_ref != unit.change_set.base_ref)
        && let Some(window) = review::CommitWindow::for_unit(&unit)
        && let Some(page) = review::committed(&path, &window).await
        && let Some(review) = &mut unit.change_set.review
    {
        review.page = page;
    }
    let insights = crate::insight::analyze(&unit, &source_events);
    let snapshot = {
        let mut core = state.core.lock();
        return_if!(!connected(&core));
        let live = core.projects.entry(key.clone()).or_default();
        return_if!(!live.record(&unit, &insights));
        let blocked = state.cognition_blocked.contains(&key);
        (!blocked).then(|| store::CognitionSnapshot::new(&key, live.work_units.clone().into(), live.insights.clone().into()))
    };
    if let Some(snapshot) = snapshot {
        let dir = state.project_dir(&path);
        match store::save(&dir, &key, &snapshot) {
            Ok(_) => state.briefings.schedule(&key, dir, std::iter::empty()),
            Err(e @ store::CognitionStoreError::Durability { .. }) => log::error!("快照已更新，断电后是否保留尚未确认。{e}"),
            Err(e) => log::error!("本轮认知产物仅保留在内存。{e}"),
        }
    } else {
        log::error!("项目 {key} 的认知快照此前加载失败，本轮仅保留在内存。请先备份并修复 cognition.json");
    }
    emit(&state.app, "workunit:completed", &unit);
    insights.iter().for_each(|i| emit(&state.app, "insight:new", i));
    if let Some(primary) = crate::insight::primary(&insights) {
        let outcome = queue::push_insight_card(state, primary, boundary_event_id, path, unit.change_set.review.map(|r| r.page));
        log::info!("WorkUnit 已收口:id={} insights={} card={outcome:?}", unit.id, insights.len());
    } else {
        log::info!("WorkUnit 已收口但无可投递证据:id={}", unit.id);
    }
}

state_command!(work_units_list -> Vec<WorkUnit>, |state| state.core.lock().active().map(|p| p.work_units.iter().rev().cloned().collect()).unwrap_or_default());

state_command!(insights_list -> Vec<Insight>, |state| state.core.lock().active().map(|p| p.insights.iter().rev().cloned().collect()).unwrap_or_default());

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::{Excerpt, SCHEMA};

    fn event(emitter: &str, event_type: &str, intent: &str) -> NormalizedEvent {
        NormalizedEvent {
            schema: SCHEMA.into(),
            id: "event".into(),
            emitter: emitter.into(),
            event_type: event_type.into(),
            tool_name: String::new(),
            ts: 1,
            project_path: "C:/repo".into(),
            session_id: "session".into(),
            execution: None,
            excerpt: Excerpt { intent: intent.into(), ..Default::default() },
        }
    }

    #[test]
    fn automatic_pipeline_waits_for_turn_boundary() {
        assert_eq!(automatic_route(&event("opencode", "tool.completed", "edit")), AutomaticRoute::AwaitBoundary);
        assert_eq!(automatic_route(&event("opencode", "turn.ended", "回合结束")), AutomaticRoute::WorkUnit);
    }

    #[test]
    fn watcher_without_boundary_keeps_legacy_route() {
        assert_eq!(automatic_route(&event("claude-code-watcher", "tool.completed", "edit")), AutomaticRoute::LegacyWatcher);
    }

    #[test]
    fn subagent_stop_does_not_route_as_completed_workunit() {
        assert_eq!(automatic_route(&event("claude-code-bridge", "turn.ended", "子代理回合结束")), AutomaticRoute::AwaitBoundary);
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "Windows Tauri integration, run in a dedicated test process"]
    fn windows_two_turns_in_same_second() {
        use crate::events::EventStore;
        use std::time::Duration;
        let dir = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let path = repo.path().to_str().unwrap();
        assert!(std::process::Command::new("git").args(["init", "-q", path]).status().unwrap().success());
        let mut context = tauri::generate_context!();
        context.config_mut().app.windows.clear();
        let app = tauri::Builder::default().any_thread().build(context).unwrap();
        let state = AppState::init_in(app.handle(), dir.path().to_owned()).unwrap();
        let (hold, wait) = tokio::sync::oneshot::channel();
        state.core.lock().project_live(path).completion = Some(wait);
        for (n, exit) in [1, 0].into_iter().enumerate() {
            let mut check = event("opencode-plugin", "tool.completed", "cargo test");
            check.id = format!("check-{n}");
            check.project_path = path.into();
            check.tool_name = "bash".into();
            check.excerpt.exit_code = Some(exit);
            let mut end = event("opencode-plugin", "turn.ended", "本轮处理结束");
            end.id = format!("end-{n}");
            end.project_path = path.into();
            assert!(EventStore::ingest(&state, check).unwrap().is_some());
            assert!(EventStore::ingest(&state, end.clone()).unwrap().is_some());
            assert!(EventStore::ingest(&state, end).unwrap().is_none());
        }
        let final_wait = {
            let mut core = state.core.lock();
            let live = core.project_live(path);
            assert!(live.work_units.is_empty());
            // The older boundary must survive eviction from the incoming event window.
            live.events.clear();
            live.completion.take().unwrap()
        };
        drop(hold);
        tauri::async_runtime::block_on(async {
            let _ = tokio::time::timeout(Duration::from_secs(16), final_wait).await.unwrap();
        });
        let saved = crate::cognition_store::load(&state.project_dir(path), &project_key(path)).unwrap().unwrap();
        let units = &saved.work_units;
        assert_eq!(units.len(), 2);
        assert_eq!(units[0].events, ["check-0", "end-0"]);
        assert_eq!(units[1].events, ["check-1", "end-1"]);
        assert_eq!(units[0].tests[0].status, workunit::TestStatus::Failed);
        assert_eq!(units[1].tests[0].status, workunit::TestStatus::Passed);
    }
}
