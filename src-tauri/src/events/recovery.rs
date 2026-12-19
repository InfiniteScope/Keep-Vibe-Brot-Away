//! A boundary can reach events.log before the asynchronous worker commits it.
//! Only the local JSONL envelope carries this receipt. The HTTP event type
//! ignores it, and the original commands and output stay in their own rows.
use super::*;
use workunit::CompletedWorkUnit;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Mark {
    unit: String,
    proof: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Row<E> {
    #[serde(flatten)]
    pub event: E,
    #[serde(rename = "_kvbaCheckV1", default, skip_serializing_if = "Option::is_none", deserialize_with = "read_mark")]
    pub pending: Option<Mark>,
}

// A malformed receipt cannot turn a real boundary into a missing event.
fn read_mark<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Mark>, D::Error> {
    Ok(serde_json::from_value(Value::deserialize(d)?).ok())
}

impl Mark {
    fn from_turn(turn: &CompletedWorkUnit) -> Option<Self> {
        let unit = &turn.work_unit;
        if unit.agent == crate::codex::EMITTER || !unit.checks().any(|t| matches!(t.status, TestStatus::Failed | TestStatus::Passed)) {
            return None;
        }
        let key = project_key(&turn.project_path);
        if turn.source_events.iter().any(|e| e.schema != SCHEMA || e.emitter == crate::codex::EMITTER || project_key(&e.project_path) != key) {
            return None;
        }
        let bytes = serde_json::to_vec(&(&turn.source_events, unit.active_since)).ok()?;
        Some(Self { unit: unit.id.clone(), proof: short_id(bytes, 32) })
    }
}

pub(super) fn append(live: &mut ProjectLive, event: NormalizedEvent) {
    live.pending_checks.resize(live.events.len(), None);
    push_recent(&mut live.events, event, ROLLING_LIMIT);
    push_recent(&mut live.pending_checks, None, ROLLING_LIMIT);
}

pub(crate) fn mark(live: &mut ProjectLive, turn: &CompletedWorkUnit) {
    if let Some(slot) = live.pending_checks.back_mut() {
        *slot = Mark::from_turn(turn);
    }
}

pub(super) fn write(path: &Path, live: &ProjectLive) -> anyhow::Result<()> {
    if live.pending_checks.iter().all(Option::is_none) {
        return write_log(path, &live.events);
    }
    let rows = live.events.iter().enumerate().map(|(i, event)| Row { event, pending: live.pending_checks.get(i).cloned().flatten() });
    write_log(path, &rows.collect())
}

// Drop committed receipts on the next ordinary log write. A crash between the
// two writes is harmless because the snapshot is authoritative at startup.
pub(crate) fn forget_committed(live: &mut ProjectLive) {
    for slot in &mut live.pending_checks {
        if slot.as_ref().is_some_and(|m| live.work_units.iter().any(|u| u.id == m.unit)) {
            *slot = None;
        }
    }
}

/// Called before any service can see the restored project. Reconstruct only
/// the recorded checks. No Git reads, cards, model requests or dispatches.
pub(crate) fn resume(live: &mut ProjectLive, dir: &Path, key: &str) {
    if live.pending_checks.iter().all(Option::is_none) {
        return;
    }
    let mut changed = false;
    for (index, event) in std::mem::take(&mut live.events).into_iter().enumerate() {
        live.events.push_back(event);
        let Some(Some(mark)) = live.pending_checks.get(index) else { continue };
        let boundary = live.events.back().unwrap();
        if project_key(&boundary.project_path) != key || !workunit::is_completion_boundary(boundary) {
            continue;
        }
        let Some(turn) = workunit::aggregate_at_boundary(&live.events, &boundary.id) else { continue };
        if Mark::from_turn(&turn).as_ref() != Some(mark) {
            log::warn!("项目 {key} 的待恢复回合证据不完整，保留原有快照。");
            continue;
        }
        let mut unit = turn.work_unit;
        unit.change_set.collection_error = Some("重启后仅恢复已记录的命令检查，未重新读取工作区。".into());
        changed |= live.record(&unit, &[]);
    }
    if !changed {
        return;
    }
    let mut snapshot = live.snapshot(key);
    snapshot.changed(now_ts());
    let persisted = store::save_if_current(dir, key, &snapshot, live.persisted_id.as_deref());
    let saved = match persisted {
        Ok(_) => true,
        Err(e @ store::CognitionStoreError::Durability { .. }) => {
            log::error!("项目 {key} 的检查已恢复，断电后是否保留尚未确认。{e}");
            true
        }
        Err(e) => {
            log::error!("项目 {key} 的检查暂时只恢复到内存。{e}");
            false
        }
    };
    if saved {
        live.persisted_id = Some(snapshot.snapshot_id.clone());
    }
    live.unsaved = !saved;
    live.restore_snapshot(snapshot);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::load_persisted;

    const PROJECT: &str = "C:/fixtures/local";

    fn turn(live: &mut ProjectLive, agent: &str, cwd: &str, code: Option<i32>) {
        let n = live.events.len();
        let event = NormalizedEvent {
            schema: SCHEMA.into(),
            project_path: PROJECT.into(),
            session_id: "session".into(),
            emitter: agent.into(),
            ts: 100 + n as i64,
            ..Default::default()
        };
        let exec = ExecutionEvidence {
            id: format!("call-{n}"),
            command: "npm test".into(),
            cwd: cwd.into(),
            exit_code: code,
            result_source: "adapter".into(),
            ..Default::default()
        };
        let tool = NormalizedEvent { id: format!("check-{n}"), event_type: "tool.completed".into(), execution: Some(exec), ..event.clone() };
        let end = NormalizedEvent { id: format!("end-{n}"), event_type: "turn.ended".into(), ..event };
        append(live, tool.sanitize().unwrap());
        append(live, end.sanitize().unwrap());
        let turn = workunit::aggregate_at_boundary(&live.events, &format!("end-{n}")).unwrap();
        mark(live, &turn);
    }

    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("projects").join(project_key(PROJECT));
        fs::create_dir_all(&dir).unwrap();
        let mut live = ProjectLive::default();
        turn(&mut live, "qoder-hook", "C:/fixtures/local/web", Some(1));
        write(&dir.join("events.log"), &live).unwrap();
        (root, dir)
    }

    #[test]
    fn marked_checks_recover_once_without_replaying_a_different_directory_as_a_fix() {
        let (root, dir) = fixture();
        let key = project_key(PROJECT);
        let log = dir.join("events.log");
        let mut live = ProjectLive::default();
        turn(&mut live, "qoder-hook", "C:/fixtures/local/web", Some(1));
        turn(&mut live, "qoder-hook", "C:/fixtures/local/app", Some(0));
        write(&log, &live).unwrap();
        let text = fs::read_to_string(&log).unwrap();
        assert_eq!(text.matches("npm test").count(), 2);
        assert_eq!(text.matches("_kvbaCheckV1").count(), 2);
        let (mut core, blocked) = load_persisted(root.path()).unwrap();
        assert!(blocked.is_empty() && core.queue.is_empty() && core.history.is_empty());
        let recovered = core.projects.remove(&key).unwrap();
        assert_eq!(recovered.work_units.len(), 2);
        assert!(recovered.pending_checks.iter().all(Option::is_none));
        assert!(recovered.insights.is_empty());
        assert!(!recovered.unsaved);
        let saved = store::load(&dir, &key).unwrap().unwrap();
        assert_eq!(saved.project.revision, 2);
        assert_eq!(saved.unresolved().groups.len(), 1);
        assert_eq!(saved.unresolved().passed.len(), 1);
        assert_eq!(recovered.persisted_id.as_ref(), Some(&saved.snapshot_id));
        assert_eq!(fs::read_to_string(&log).unwrap(), text);
        let (mut core, _) = load_persisted(root.path()).unwrap();
        assert_eq!(core.projects[&key].work_units.len(), 2);
        assert_eq!(store::load(&dir, &key).unwrap().unwrap(), saved);
        let mut live = core.projects.remove(&key).unwrap();
        write(&log, &live).unwrap();
        assert!(!fs::read_to_string(&log).unwrap().contains("_kvbaCheckV1"));

        // Resume a matching retry on top of a saved project. The existing
        // history survives, and the open failure can finally be closed.
        turn(&mut live, "qoder-hook", "C:/fixtures/local/web", Some(0));
        write(&log, &live).unwrap();
        let (core, _) = load_persisted(root.path()).unwrap();
        assert_eq!(core.projects[&key].work_units.len(), 3);
        let next = store::load(&dir, &key).unwrap().unwrap();
        assert_eq!(&next.work_units[..2], &saved.work_units);
        assert!(next.unresolved().groups.is_empty());
        assert_eq!(next.unresolved().passed.len(), 2);
        assert!(next.unresolved().passed.iter().all(|p| p.changed));
    }

    #[test]
    fn legacy_logs_incomplete_evidence_and_foreign_projects_never_create_a_snapshot() {
        let (root, dir) = fixture();
        let log = dir.join("events.log");
        let rows = fs::read_to_string(&log).unwrap();
        let (tool, end) = rows.trim_end().split_once('\n').unwrap();
        // HTTP decodes only the public event, ignoring local receipt fields.
        let public: NormalizedEvent = serde_json::from_str(end).unwrap();
        let old = serde_json::to_string(&public).unwrap();
        assert!(!old.contains("_kvbaCheckV1"));
        let mut broken: Value = serde_json::from_str(end).unwrap();
        broken["_kvbaCheckV1"] = json!(true);
        let mut altered: Value = serde_json::from_str(tool).unwrap();
        altered["execution"]["exitCode"] = json!(0);
        for content in [format!("{tool}\n{old}"), format!("{tool}\n{broken}"), format!("{altered}\n{end}"), end.to_owned(), tool.to_owned()] {
            fs::write(&log, &content).unwrap();
            let (core, _) = load_persisted(root.path()).unwrap();
            let live = &core.projects[&project_key(PROJECT)];
            assert_eq!(live.events.len(), content.lines().count());
            assert!(live.work_units.is_empty());
            assert!(!dir.join(store::COGNITION_FILE).exists());
        }
        let foreign = root.path().join("projects").join(project_key("other"));
        fs::create_dir_all(&foreign).unwrap();
        fs::write(foreign.join("events.log"), &rows).unwrap();
        let (core, _) = load_persisted(root.path()).unwrap();
        assert!(core.projects[&project_key("other")].work_units.is_empty());
        assert!(!foreign.join(store::COGNITION_FILE).exists());
    }

    #[test]
    fn recovery_respects_damaged_snapshots_and_incomplete_legacy_data() {
        for file in [store::COGNITION_FILE, store::LEGACY_WORK_UNITS_FILE] {
            let (root, dir) = fixture();
            let original = if file == store::COGNITION_FILE { "{broken" } else { "[]" };
            fs::write(dir.join(file), original).unwrap();
            let (core, blocked) = load_persisted(root.path()).unwrap();
            let key = project_key(PROJECT);
            assert!(blocked.contains(&key));
            assert!(core.projects[&key].work_units.is_empty());
            assert_eq!(fs::read_to_string(dir.join(file)).unwrap(), original);
            assert_eq!(dir.join(store::COGNITION_FILE).exists(), file == store::COGNITION_FILE);
        }
    }

    #[test]
    fn local_codex_and_unknown_results_never_receive_a_mark() {
        let mut live = ProjectLive::default();
        turn(&mut live, crate::codex::EMITTER, PROJECT, Some(1));
        turn(&mut live, "qoder-hook", PROJECT, None);
        assert!(live.pending_checks.iter().all(Option::is_none));
    }
}
