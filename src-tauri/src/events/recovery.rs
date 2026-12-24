//! A boundary can reach events.log before the asynchronous worker commits it.
//! Only the local JSONL envelope carries this receipt. The HTTP event type
//! ignores it, and the original commands and output stay in their own rows.
use super::*;
use std::io::{Read, Seek, SeekFrom};
use workunit::CompletedWorkUnit;

const LOG_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Mark {
    unit: String,
    proof: String,
}

// Only the local log carries recovery metadata. Keep the exact encoded line
// alongside the live event so ingest never has to re-encode the full window.
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Receipt {
    #[serde(rename = "_kvbaCheckV1", default, skip_serializing_if = "Option::is_none", deserialize_with = "read_mark")]
    pending: Option<Mark>,
    #[serde(rename = "_kvbaGapAfterV1", default, skip_serializing_if = "std::ops::Not::not")]
    gap_after: bool,
    #[serde(skip)]
    line: Vec<u8>,
}

#[derive(Serialize, Deserialize)]
struct Row<E, R = Receipt> {
    #[serde(flatten)]
    event: E,
    #[serde(flatten)]
    receipt: R,
}

impl Receipt {
    fn encode(&mut self, event: &NormalizedEvent) {
        self.line = serde_json::to_vec(&Row { event, receipt: &*self }).expect("normalized event fields serialize to JSON");
        self.line.push(b'\n');
    }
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
    let mut receipt = Receipt::default();
    receipt.encode(&event);
    push_recent(&mut live.events, event, ROLLING_LIMIT);
    push_recent(&mut live.receipts, receipt, ROLLING_LIMIT);
    trim(live);
}

// Evict only whole rows, oldest first. If the newest row alone cannot fit,
// keep it available for live processing and do not overwrite the last good log.
fn trim(live: &mut ProjectLive) {
    let mut size = live.receipts.iter().map(|r| r.line.len()).sum::<usize>();
    while size > LOG_BYTES && live.receipts.len() > 1 {
        size -= live.receipts.pop_front().unwrap().line.len();
        live.events.pop_front();
    }
}

pub(crate) fn mark(live: &mut ProjectLive, turn: &CompletedWorkUnit) {
    if let Some(mark) = Mark::from_turn(turn)
        && let (Some(receipt), Some(event)) = (live.receipts.back_mut(), live.events.back())
    {
        receipt.pending = Some(mark);
        receipt.encode(event);
        trim(live);
    }
}

pub(super) fn write(path: &Path, live: &ProjectLive) -> anyhow::Result<()> {
    let size = live.receipts.iter().map(|r| r.line.len()).sum::<usize>();
    anyhow::ensure!(live.receipts.len() == live.events.len() && size <= LOG_BYTES, "事件记录不完整或单条超过日志上限");
    let mut bytes = Vec::with_capacity(size);
    for receipt in &live.receipts {
        bytes.extend_from_slice(&receipt.line);
    }
    store::write_atomic(path, &bytes).map_err(Into::into)
}

// A legacy file can exceed today's budget. Read one extra byte to distinguish
// a complete first line at the exact limit from the tail of an older event.
fn tail(path: &Path) -> io::Result<Vec<u8>> {
    let mut file = fs::File::open(path)?;
    let len = file.metadata()?.len();
    let start = len.saturating_sub(LOG_BYTES as u64 + 1);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = vec![0; (len - start) as usize];
    file.read_exact(&mut bytes)?;
    if bytes.len() > LOG_BYTES {
        let skip = bytes.iter().position(|&b| b == b'\n').map_or(bytes.len(), |n| n + 1);
        bytes.drain(..skip);
    }
    Ok(bytes)
}

pub(crate) fn read(path: &Path, key: &str, live: &mut ProjectLive) {
    let bytes = match tail(path) {
        Ok(bytes) if !bytes.is_empty() => bytes,
        Ok(_) => return,
        Err(e) => {
            when!(e.kind() != io::ErrorKind::NotFound => log::warn!("项目 {key} 的事件日志读取失败。{:?}", e.kind()));
            return;
        }
    };
    let mut dropped = 0;
    let mut gap = false;
    let mut remaining = LOG_BYTES;
    for line in bytes.strip_suffix(b"\n").unwrap_or(&bytes).rsplit(|&b| b == b'\n') {
        let row = serde_json::from_slice::<Row<NormalizedEvent>>(line).ok().filter(|row| {
            let e = &row.event;
            e.schema == SCHEMA
                && EVENT_TYPES.contains(&e.event_type.as_str())
                && e.ts > 0
                && !e.id.trim().is_empty()
                && !e.project_path.trim().is_empty()
                && project_key(&e.project_path) == key
        });
        let Some(Row { event, mut receipt }) = row else {
            dropped += 1;
            gap = true;
            continue;
        };
        receipt.gap_after |= gap;
        gap = false;
        receipt.encode(&event);
        let Some(left) = remaining.checked_sub(receipt.line.len()) else { break };
        remaining = left;
        live.events.push_front(event);
        live.receipts.push_front(receipt);
        if live.events.len() == ROLLING_LIMIT {
            break;
        }
    }
    when!(dropped > 0 => log::warn!("项目 {key} 的事件日志有 {dropped} 行损坏或不属于该项目，已隔离。"));
}

// A missing row might have been a boundary, including one for another session.
// Never join events across a gap, even after the next log rewrite and restart.
pub(crate) fn aggregate(live: &ProjectLive, id: &str) -> Option<CompletedWorkUnit> {
    let mut prefix = live.receipts.iter().take(live.events.len().saturating_sub(1));
    if let Some(gap) = prefix.rposition(|r| r.gap_after) {
        let suffix = live.events.range(gap + 1..).cloned().collect();
        return workunit::aggregate_at_boundary(&suffix, id);
    }
    workunit::aggregate_at_boundary(&live.events, id)
}

// Drop committed receipts on the next ordinary log write. A crash between the
// two writes is harmless because the snapshot is authoritative at startup.
pub(crate) fn forget_committed(live: &mut ProjectLive) {
    for (event, receipt) in live.events.iter().zip(&mut live.receipts) {
        if receipt.pending.as_ref().is_some_and(|m| live.work_units.iter().any(|u| u.id == m.unit)) {
            receipt.pending = None;
            receipt.encode(event);
        }
    }
}

/// Called before any service can see the restored project. Reconstruct only
/// the recorded checks. No Git reads, cards, model requests or dispatches.
pub(crate) fn resume(live: &mut ProjectLive, dir: &Path, key: &str) {
    if live.receipts.iter().all(|r| r.pending.is_none()) {
        return;
    }
    let mut changed = false;
    for (index, event) in std::mem::take(&mut live.events).into_iter().enumerate() {
        live.events.push_back(event);
        let Some(mark) = live.receipts.get(index).and_then(|r| r.pending.as_ref()) else { continue };
        let boundary = live.events.back().unwrap();
        if project_key(&boundary.project_path) != key || !workunit::is_completion_boundary(boundary) {
            continue;
        }
        let Some(turn) = aggregate(live, &boundary.id) else { continue };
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
        let turn = aggregate(live, &format!("end-{n}")).unwrap();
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
    fn damaged_rows_do_not_erase_verified_turns_or_join_their_neighbours() {
        let key = project_key(PROJECT);
        for gap in [b"\xff".as_slice(), b"{", b"{}", br#"{"schema":"future.event"}"#] {
            let (root, dir) = fixture();
            let log = dir.join("events.log");
            let mut live = ProjectLive::default();
            turn(&mut live, "qoder-hook", PROJECT, Some(1));
            turn(&mut live, "qoder-hook", PROJECT, Some(0));
            turn(&mut live, "qoder-hook", "C:/fixtures/local/web", Some(1));
            write(&log, &live).unwrap();
            let rows = fs::read_to_string(&log).unwrap();
            let lines = rows.lines().collect_vec();
            let mut damaged = lines[..3].join("\n").into_bytes();
            damaged.push(b'\n');
            damaged.extend_from_slice(gap);
            damaged.push(b'\n');
            damaged.extend_from_slice(lines[3..].join("\n").as_bytes());
            fs::write(&log, &damaged).unwrap();

            let (mut core, _) = load_persisted(root.path()).unwrap();
            let mut recovered = core.projects.remove(&key).expect("verified rows on both sides survive");
            assert_eq!(recovered.events.len(), 6);
            assert_eq!(recovered.work_units.len(), 2);
            assert_eq!(recovered.snapshot(&key).unresolved().groups.len(), 2);
            assert_eq!(fs::read(&log).unwrap(), damaged);
            write(&log, &recovered).unwrap();
            assert!(!fs::read_to_string(&log).unwrap().contains('\u{fffd}'));
            let (mut core, _) = load_persisted(root.path()).unwrap();
            recovered = core.projects.remove(&key).unwrap();
            assert_eq!(recovered.events.len(), 6);
            assert_eq!(recovered.snapshot(&key).unresolved().groups.len(), 2);
        }
    }

    #[test]
    fn a_trailing_gap_keeps_a_pre_crash_tool_out_of_the_next_live_boundary() {
        let (root, dir) = fixture();
        let key = project_key(PROJECT);
        let log = dir.join("events.log");
        let original = fs::read_to_string(&log).unwrap();
        let (tool, end) = original.trim_end().split_once('\n').unwrap();
        let mut foreign: NormalizedEvent = serde_json::from_str(end).unwrap();
        foreign.project_path = "C:/fixtures/other".into();
        for invalid in ["{".to_owned(), serde_json::to_string(&foreign).unwrap()] {
            fs::write(&log, format!("{tool}\r\n{invalid}")).unwrap();
            let mut live = load_persisted(root.path()).unwrap().0.projects.remove(&key).unwrap();
            assert_eq!(live.events.len(), 1);
            write(&log, &live).unwrap();
            assert!(fs::read_to_string(&log).unwrap().contains("_kvbaGapAfterV1"));
            live = load_persisted(root.path()).unwrap().0.projects.remove(&key).unwrap();
            let boundary = serde_json::from_str::<NormalizedEvent>(end).unwrap();
            append(&mut live, boundary.clone());
            let after = aggregate(&live, &boundary.id).unwrap();
            assert!(after.work_unit.tests.is_empty());
            assert_eq!(after.source_events.len(), 1);
            assert_eq!(live.events.len(), live.receipts.len());
        }
    }

    #[test]
    fn legacy_log_reads_only_whole_lines_at_the_exact_budget_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.log");
        let mut data = vec![b'x'; LOG_BYTES + 5];
        data[4] = b'\n';
        data[23] = b'\n';
        fs::write(&path, &data).unwrap();
        assert_eq!(tail(&path).unwrap().len(), LOG_BYTES);
        data[4] = b'x';
        fs::write(&path, &data).unwrap();
        assert_eq!(tail(&path).unwrap().len(), data.len() - 24);
        data[23] = b'x';
        fs::write(&path, &data).unwrap();
        assert!(tail(&path).unwrap().is_empty());
    }

    #[test]
    fn a_retry_missing_its_first_row_in_an_oversized_legacy_window_cannot_clear_a_saved_failure() {
        let (root, dir) = fixture();
        let key = project_key(PROJECT);
        let log = dir.join("events.log");
        let reload = || load_persisted(root.path()).unwrap().0.projects.remove(&key).unwrap();
        let mut live = reload();
        let failed = store::load(&dir, &key).unwrap().unwrap();
        assert_eq!(failed.unresolved().groups.len(), 1);
        let mut start = live.events.back().unwrap().clone();
        start.id = "start".into();
        start.event_type = "turn.started".into();
        append(&mut live, start.clone());
        turn(&mut live, "qoder-hook", "C:/fixtures/local/web", Some(0));
        write(&log, &live).unwrap();
        let rows = fs::read_to_string(&log).unwrap();
        let lines = rows.lines().collect_vec();
        // An older version kept up to 200 rows regardless of byte size.
        // Background events from a separate session never entered this proof.
        let mut legacy = lines[..3].join("\n").into_bytes();
        let mut other = start;
        other.session_id = "other".into();
        other.event_type = "tool.completed".into();
        other.excerpt.files.push("x".repeat(LOG_BYTES / 8));
        for n in 0..8 {
            other.id = format!("background-{n}");
            legacy.push(b'\n');
            serde_json::to_writer(&mut legacy, &other).unwrap();
        }
        legacy.push(b'\n');
        legacy.extend_from_slice(lines[3..].join("\n").as_bytes());
        fs::write(&log, &legacy).unwrap();
        let mut restored = reload();
        assert!(restored.events.iter().all(|e| e.id != "start"));
        assert!(restored.events.iter().any(|e| e.execution.as_ref().is_some_and(|x| x.exit_code == Some(0))));
        assert_eq!(store::load(&dir, &key).unwrap().unwrap(), failed);
        assert_eq!(fs::read(&log).unwrap(), legacy);
        write(&log, &restored).unwrap();
        assert!(fs::metadata(&log).unwrap().len() <= LOG_BYTES as u64);
        restored = reload();
        assert_eq!(restored.snapshot(&key).unresolved().groups.len(), 1);
        turn(&mut restored, "qoder-hook", "C:/fixtures/local/web", Some(0));
        write(&log, &restored).unwrap();
        assert!(reload().snapshot(&key).unresolved().groups.is_empty());
    }

    #[test]
    fn oversized_log_keeps_the_latest_complete_utf8_rows_and_their_receipts() {
        let (root, dir) = fixture();
        let log = dir.join("events.log");
        let mut live = ProjectLive::default();
        let project = project_key(PROJECT);
        let long = "示例🦀".repeat(16_000);
        for i in 0..ROLLING_LIMIT {
            let mut event = NormalizedEvent {
                schema: SCHEMA.into(),
                id: format!("large-{i}"),
                emitter: "qoder-hook".into(),
                event_type: "tool.completed".into(),
                project_path: PROJECT.into(),
                session_id: "background".into(),
                ts: 1,
                ..Default::default()
            };
            event.excerpt.files.push(long.clone());
            append(&mut live, event.sanitize().unwrap());
        }
        turn(&mut live, "qoder-hook", PROJECT, Some(1));
        write(&log, &live).unwrap();
        let bytes = fs::read(&log).unwrap();
        assert!(bytes.len() <= LOG_BYTES, "wrote {} bytes", bytes.len());
        assert_eq!(live.events.len(), live.receipts.len());
        assert!(bytes.ends_with(b"\n"));
        let text = std::str::from_utf8(&bytes).unwrap();
        assert!(text.lines().count() < ROLLING_LIMIT && text.lines().count() > 2);
        assert!(text.contains("large-199") && !text.contains("\"large-0\""));
        assert!(text.contains("_kvbaCheckV1"));
        let (core, _) = load_persisted(root.path()).unwrap();
        assert_eq!(core.projects[&project].events.len(), text.lines().count());
        assert_eq!(core.projects[&project].work_units.len(), 1);
        assert_eq!(core.projects[&project].snapshot(&project).unresolved().groups.len(), 1);
    }

    #[test]
    fn an_impossibly_large_single_event_cannot_truncate_the_previous_log() {
        let (_root, dir) = fixture();
        let log = dir.join("events.log");
        let previous = fs::read(&log).unwrap();
        let mut live = ProjectLive::default();
        let mut event = serde_json::from_slice::<NormalizedEvent>(previous.split(|&b| b == b'\n').next().unwrap()).unwrap();
        event.excerpt.files = vec!["a".repeat(LOG_BYTES)];
        append(&mut live, event);
        assert!(write(&log, &live).is_err());
        assert_eq!(fs::read(log).unwrap(), previous);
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
        assert!(recovered.receipts.iter().all(|r| r.pending.is_none()));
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
        assert!(!core.projects.contains_key(&project_key("other")));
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
        assert!(live.receipts.iter().all(|r| r.pending.is_none()));
    }
}
