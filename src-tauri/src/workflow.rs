//! Phase 1 orchestration: boundary event -> WorkUnit -> evidence -> Insight -> capsule.

use crate::codex::Connection;
use crate::prelude::*;
use crate::project_state::storage;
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
pub(crate) fn schedule_boundary(
    state: &Arc<AppState>, live: &mut ProjectLive, event: &NormalizedEvent, turn: CompletedWorkUnit, link: Option<Connection>,
) {
    let (done, wait) = tokio::sync::oneshot::channel();
    let (previous, state) = (live.completion.replace(wait), state.clone());
    let protected = crate::events::recovery::protect(live);
    let start = review::Opening::close(live, event, &turn.source_events, link.map(|l| l.since_ms / 1000));
    spawn(async move {
        let _ = futures_util::future::OptionFuture::from(previous).await;
        process_completed(&state, turn, link, start).await;
        drop(protected);
        when!(link.is_some() => emit(&state.app, "activity:changed", &()));
        drop(done);
    });
}

async fn process_completed(state: &Arc<AppState>, turn: CompletedWorkUnit, link: Option<Connection>, start: review::Start) {
    let CompletedWorkUnit { project_path: path, boundary_event_id, source_events, work_unit: mut unit } = turn;
    let local = link.is_some();
    let (key, connected) =
        (project_key(&path), |c: &Core| link.is_none_or(|epoch| c.connection == epoch && c.settings.codex_project.as_deref() == Some(&path)));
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
    if local {
        review::finish(&path, &mut unit, prior.as_ref(), start).await;
    }
    let insights = crate::insight::analyze(&unit, &source_events);
    let writer = storage::writer(state, &key).await;
    // The directory can change while Git is being read. Keep this entire
    // attempt private until it is still authorized and ready to publish.
    let mut snapshot = {
        let core = state.core.lock();
        return_if!(!connected(&core));
        let Some(snapshot) = stage_turn(&core.projects[&key], &key, &unit, &insights) else { return };
        snapshot
    };
    if local {
        let segment = snapshot.project.timeline.segment;
        snapshot.update_inventory(&path, true).await;
        if !connected(&state.core.lock()) {
            return;
        }
        if segment != snapshot.project.timeline.segment {
            snapshot.project.timeline.observe(&unit, snapshot.project.revision);
        }
    }
    snapshot.changed(now_ts());
    match storage::write(state, snapshot, true).await {
        Ok(true) => state.briefings.schedule(&key, state.project_dir(&path), std::iter::empty()),
        Ok(false) => log::error!("项目 {key} 的新证据暂时仅保留在本机内存。请先备份并修复 cognition.json"),
        Err(e) => log::error!("无法更新项目快照。{e}"),
    }
    drop(writer);
    emit(&state.app, "workunit:completed", &unit);
    insights.iter().for_each(|i| emit(&state.app, "insight:new", i));
    if let Some(primary) = crate::insight::primary(&insights) {
        let outcome = queue::push_insight_card(state, primary, boundary_event_id, path, unit.change_set.review.map(|r| r.page));
        log::info!("WorkUnit 已收口:id={} insights={} card={outcome:?}", unit.id, insights.len());
    } else {
        log::info!("WorkUnit 已收口但无可投递证据:id={}", unit.id);
    }
}

fn stage_turn(live: &ProjectLive, key: &str, unit: &WorkUnit, insights: &[Insight]) -> Option<store::CognitionSnapshot> {
    let mut staged = ProjectLive {
        work_units: live.work_units.clone(),
        insights: live.insights.clone(),
        project: live.project.clone(),
        ..Default::default()
    };
    staged.record(unit, insights).then(|| staged.snapshot(key))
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
            if n == 0 {
                let folder = state.ensure_project_dir(path).unwrap();
                let log = folder.join("events.log");
                fs::create_dir(&log).unwrap();
                assert!(EventStore::ingest(&state, check.clone()).unwrap_err().is::<crate::events::StoreUnavailable>());
                assert!(state.core.lock().recent_event_fp.is_empty());
                fs::rename(log, folder.join("aside")).unwrap();
            }
            assert!(EventStore::ingest(&state, check).unwrap().is_some());
            assert!(EventStore::ingest(&state, end.clone()).unwrap().is_some());
            assert!(EventStore::ingest(&state, end.clone()).unwrap().is_none());
            if n == 0 {
                // Only the acknowledged event log survives an exit while the
                // completion worker is waiting. Use a separate profile so the
                // original worker can still exercise normal completion below.
                let interrupted = tempfile::tempdir().unwrap();
                let key = project_key(path);
                let data = interrupted.path().join("projects").join(&key);
                fs::create_dir_all(&data).unwrap();
                fs::copy(state.project_dir(path).join("events.log"), data.join("events.log")).unwrap();
                let restart = || AppState::init_in(app.handle(), interrupted.path().to_owned()).unwrap();
                let recovered = restart();
                let first = store::load(&data, &key).unwrap().unwrap();
                assert_eq!(first.work_units.len(), 1);
                assert_eq!(first.unresolved().groups.len(), 1);
                assert!(first.work_units[0].change_set.base_ref.is_none());
                assert_eq!(first.work_units[0].change_set.scope, ChangeScope::Unavailable);
                assert!(recovered.core.lock().queue.is_empty());
                assert!(EventStore::ingest(&recovered, end).unwrap().is_none());
                drop(recovered);
                assert_eq!(restart().core.lock().projects[&key].work_units.len(), 1);
                assert_eq!(store::load(&data, &key).unwrap().unwrap(), first);
            }
        }
        // Backpressure is limited to the first real eviction. Both checks
        // must remain replayable while their completion workers are stalled.
        let probe = |i: usize| {
            let mut ev = event("opencode-plugin", "tool.started", &format!("probe {i}"));
            ev.project_path = path.into();
            ev.id = format!("probe-{i}");
            ev.session_id = "other".into();
            ev
        };
        for i in 4..crate::events::ROLLING_LIMIT {
            assert!(EventStore::ingest(&state, probe(i)).unwrap().is_some());
        }
        let log = state.project_dir(path).join("events.log");
        let before = fs::read(&log).unwrap();
        let overflow = probe(crate::events::ROLLING_LIMIT);
        assert!(EventStore::ingest(&state, overflow.clone()).unwrap_err().is::<crate::events::StoreUnavailable>());
        assert_eq!(fs::read(&log).unwrap(), before);
        let final_wait = {
            let mut core = state.core.lock();
            let live = core.project_live(path);
            assert!(live.work_units.is_empty());
            assert_eq!(live.events.front().unwrap().id, "check-0");
            live.completion.take().unwrap()
        };
        drop(hold);
        tauri::async_runtime::block_on(async {
            let _ = tokio::time::timeout(Duration::from_secs(16), final_wait).await.unwrap();
        });
        assert!(EventStore::ingest(&state, overflow.clone()).unwrap().is_some());
        assert!(EventStore::ingest(&state, overflow).unwrap().is_none());
        assert_eq!(state.core.lock().project_live(path).events.front().unwrap().id, "end-0");
        let saved = crate::cognition_store::load(&state.project_dir(path), &project_key(path)).unwrap().unwrap();
        let units = &saved.work_units;
        assert_eq!(units.len(), 2);
        assert_eq!(units[0].events, ["check-0", "end-0"]);
        assert_eq!(units[1].events, ["check-1", "end-1"]);
        assert_eq!(units[0].tests[0].status, workunit::TestStatus::Failed);
        assert_eq!(units[1].tests[0].status, workunit::TestStatus::Passed);
        // Simulate a disconnect during inventory collection, after staging a
        // third turn. Dropping that attempt must not affect the next read.
        let key = project_key(path);
        let mut third = units[1].clone();
        third.id = "wu_ffffffffffffffff".into();
        third.end_at += 1;
        let staged = stage_turn(&state.core.lock().projects[&key], &key, &third, &[]).unwrap();
        assert_eq!(staged.work_units.len(), 3);
        state.core.lock().settings.codex_project = None;
        drop(staged);
        let core = state.core.lock();
        let live = &core.projects[&key];
        assert_eq!(live.work_units.len(), 2);
        assert_eq!(live.project, saved.project);
        assert!(!live.unsaved);
        assert_eq!(live.persisted_id.as_deref(), Some(saved.snapshot_id.as_str()));
    }
}
