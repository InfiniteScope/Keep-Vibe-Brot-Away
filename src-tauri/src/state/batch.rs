//! A reserved deferred request remains on disk until its card is committed.
//! The ID is derived only for deferred cards, never for normal new events.
use super::*;

#[derive(Default)]
pub(crate) struct File {
    hash: Option<blake3::Hash>,
    damaged: bool,
    pub(crate) active: Option<BatchItem>,
    drafts: HashMap<String, Draft>,
}

// Persist only the normalized fields that will be used to build a card.
// In particular a provider response cannot supply its own project or origin.
records! {
    struct Draft {
        kind: String, severity: String, text: String, theme: String, ref_files: Vec<String>, from_llm: bool,
    }
    struct Row {
        #[serde(flatten)] item: BatchItem,
        #[serde(default, skip_serializing_if = "Option::is_none")] draft: Option<Draft>,
    }
}

impl File {
    pub(crate) fn has_draft(&self, item: &BatchItem) -> bool {
        !self.drafts.is_empty() && self.drafts.contains_key(&item.delivery_id())
    }

    pub(crate) fn stage(&mut self, item: &BatchItem, analysis: &AnalysisOut) {
        let AnalysisOut { kind, severity, text, theme, ref_files, from_llm, .. } = analysis.clone();
        self.drafts.insert(item.delivery_id(), Draft { kind, severity, text, theme, ref_files, from_llm });
    }

    pub(crate) fn prepared(&self, item: &BatchItem) -> Option<AnalysisOut> {
        let Draft { kind, severity, text, theme, ref_files, from_llm } = self.drafts.get(&item.delivery_id())?.clone();
        Some(AnalysisOut {
            kind,
            severity,
            text,
            theme,
            ref_files,
            from_llm,
            project_path: Some(item.project_path.clone()),
            ..Default::default()
        })
    }
}

impl BatchItem {
    pub(crate) fn delivery_id(&self) -> String {
        // A fixed tuple avoids relying on the JSON field order of a struct.
        let key = (&self.project_path, &self.ref_event_id, self.created_at, self.pass.branch, &self.pass.theme_hint);
        let bytes = serde_json::to_vec(&key).expect("batch identity contains only plain wire values");
        format!("batch-{}", short_id(bytes, 32))
    }
}

pub(super) fn restore(dir: &Path, core: &mut Core, now: i64, committed: HashSet<String>, withheld: HashSet<String>) -> anyhow::Result<()> {
    // Even an expired card may be the only proof of a paid delivery. Do not
    // let a later queue cleanup erase it while we cannot reconcile the batch.
    let unresolved = || {
        committed
            .iter()
            .chain(&withheld)
            .any(|id| id.strip_prefix("batch-").is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())))
    };
    const UNVERIFIED: &str = "无法核对已补发的卡片。为避免重复投递，已保留原件。请检查 batch.json 后重启。";
    let bytes = match store::read_bytes(&dir.join("batch.json")) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return Ok(()),
        Err(e) => {
            anyhow::ensure!(!unresolved(), UNVERIFIED);
            log::warn!("无法读取暂存记录，保留原件。{e}");
            return Ok(());
        }
    };
    core.batch.hash = Some(blake3::hash(&bytes));
    let Ok(rows) = serde_json::from_slice::<Vec<Row>>(&bytes) else {
        anyhow::ensure!(!unresolved(), UNVERIFIED);
        core.batch.damaged = true;
        log::warn!("暂存记录损坏，重写前会保留原件。");
        return Ok(());
    };
    let fresh = BatchItem::fresh(now);
    let mut retired = false;
    for Row { item, draft } in rows {
        let id = item.delivery_id();
        if committed.contains(&id) {
            retired = true;
        } else if fresh(&item) {
            anyhow::ensure!(!withheld.contains(&id), "损坏的卡片可能对应尚未完成的补发。请保留并检查队列、历史和 batch.json。");
            if let Some(draft) = draft {
                core.batch.drafts.insert(id, draft);
            }
            core.pending_batch.push_back(item);
        }
    }
    // Persist retirement before any queue cleanup can erase its last proof,
    // even after multiple crashes during recovery.
    if retired {
        save(dir, core)?;
    }
    Ok(())
}

pub(crate) fn save_batch(dir: &Path, core: &mut Core) -> Result<(), &'static str> {
    save(dir, core).map_err(|error| {
        log::warn!("暂存记录未能保存，{error}");
        llm::budget::BATCH_UNSAVED
    })
}

fn save(dir: &Path, core: &mut Core) -> anyhow::Result<()> {
    let path = dir.join("batch.json");
    let file = &mut core.batch;
    let items = file.active.iter().chain(&core.pending_batch);
    let ids = items.clone().map(BatchItem::delivery_id).collect_vec();
    file.drafts.retain(|id, _| ids.contains(id));
    let rows = items.zip(ids).map(|(item, id)| Row { item: item.clone(), draft: file.drafts.get(&id).cloned() }).collect_vec();
    if rows.is_empty() && (file.hash.is_none() || file.damaged) {
        return Ok(());
    }
    let original = store::read_bytes(&path)?;
    anyhow::ensure!(original.as_deref().map(blake3::hash) == file.hash, "暂存文件已变化，请重启后重试。");
    if file.damaged
        && let Some(raw) = original
    {
        store::backup_checked(&dir.join(format!("batch.invalid-{}.json", short_id(&raw, 16))), &raw)?;
    }
    let bytes = serde_json::to_vec(&rows)?;
    let hash = Some(blake3::hash(&bytes));
    if hash != file.hash {
        store::write_atomic(&path, &bytes)?;
        file.hash = hash;
        file.damaged = false;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str) -> BatchItem {
        let pass = GatePass { branch: gate::Branch::Review, score: 80, p0: false, theme_hint: "account".into(), reason: String::new() };
        BatchItem { pass, project_path: "fake".into(), ref_event_id: id.into(), created_at: now_ts() }
    }

    #[test]
    fn an_inflight_retry_survives_a_sweep_but_an_already_published_card_is_not_sent_again() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let mut core = Core::empty(Settings::default());
        let first = item("first");
        core.batch.active = Some(first.clone());
        core.pending_batch.push_back(item("other"));
        save_core_locked(dir, &mut core);
        let (mut restarted, _) = load_persisted(dir).unwrap();
        assert_eq!(restarted.pending_batch.len(), 2);
        let card = Card { id: first.delivery_id(), status: "pending".into(), created_at: now_ts(), ..Default::default() };
        restarted.queue.push_back(card);
        queue::persist_queue(&mut restarted, dir).unwrap();
        let (mut restored, _) = load_persisted(dir).unwrap();
        assert_eq!(restored.pending_batch.len(), 1);
        assert_eq!(restored.pending_batch[0].ref_event_id, "other");
        let published = restored.queue.pop_front().unwrap();
        restored.history.push(published);
        queue::persist_queue(&mut restored, dir).unwrap();
        assert_eq!(load_persisted(dir).unwrap().0.pending_batch.len(), 1);
    }

    #[test]
    fn an_invalid_card_id_alone_cannot_retire_the_only_valid_draft() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let mut core = Core::empty(Settings::default());
        let first = item("first");
        let id = first.delivery_id();
        core.batch.stage(&first, &AnalysisOut { text: "stored response".into(), ..Default::default() });
        core.pending_batch.push_back(first);
        save(dir, &mut core).unwrap();
        let original = fs::read(dir.join("batch.json")).unwrap();
        for file in ["queue.json", "history.json"] {
            write_json(dir.join(file), &json!([{"id":id}])).unwrap();
            assert!(load_persisted(dir).is_err());
            assert_eq!(fs::read(dir.join("batch.json")).unwrap(), original);
            write_json(dir.join(file), &json!([])).unwrap();
        }
        let (core, _) = load_persisted(dir).unwrap();
        assert_eq!(core.batch.prepared(&core.pending_batch[0]).unwrap().text, "stored response");
    }

    #[test]
    fn expiry_cannot_erase_proof_of_a_committed_retry() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let mut first = item("first");
        first.created_at -= 3 * 3600;
        let old = Card { id: first.delivery_id(), status: "pending".into(), created_at: first.created_at, ..Default::default() };
        write_json(dir.join("queue.json"), &[old]).unwrap();
        write_json(dir.join("batch.json"), &[first, item("other")]).unwrap();
        for _ in 0..2 {
            let (mut core, _) = load_persisted(dir).unwrap();
            assert!(core.queue.is_empty());
            assert_eq!(core.pending_batch.len(), 1);
            assert_eq!(core.pending_batch[0].ref_event_id, "other");
            queue::persist_queue(&mut core, dir).unwrap();
        }
    }

    #[test]
    fn an_unreadable_batch_cannot_lose_the_last_delivery_receipt() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let batch = dir.join("batch.json");
        let queue = dir.join("queue.json");
        let mut sent = item("sent");
        sent.created_at -= 3 * 3600;
        let old = Card { id: sent.delivery_id(), status: "pending".into(), created_at: sent.created_at, ..Default::default() };
        write_json(&queue, &[old]).unwrap();
        let receipt = fs::read(&queue).unwrap();
        fs::create_dir(&batch).unwrap();
        assert!(load_persisted(dir).is_err());
        assert_eq!(fs::read(&queue).unwrap(), receipt);
        fs::remove_dir(&batch).unwrap();
        fs::write(&batch, b"[{").unwrap();
        assert!(load_persisted(dir).is_err());
        assert_eq!(fs::read(&batch).unwrap(), b"[{");
        assert_eq!(fs::read(&queue).unwrap(), receipt);

        write_json(&batch, &[sent]).unwrap();
        let (mut restored, _) = load_persisted(dir).unwrap();
        assert!(restored.pending_batch.is_empty() && restored.queue.is_empty());
        assert_eq!(fs::read(&batch).unwrap(), b"[]");
        queue::persist_queue(&mut restored, dir).unwrap();
        assert!(load_persisted(dir).unwrap().0.pending_batch.is_empty());
    }

    #[test]
    fn do_not_replace_foreign_batches_and_retain_a_damaged_original() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let path = dir.join("batch.json");
        fs::write(&path, b"[{").unwrap();
        let (mut restored, _) = load_persisted(dir).unwrap();
        save(dir, &mut restored).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"[{");
        restored.pending_batch.push_back(item("valid"));
        save(dir, &mut restored).unwrap();
        let backup = dir.join(format!("batch.invalid-{}.json", short_id(b"[{", 16)));
        assert_eq!(fs::read(backup).unwrap(), b"[{");
        fs::write(&path, b"[]").unwrap();
        assert!(save(dir, &mut restored).is_err());
        assert_eq!(fs::read(path).unwrap(), b"[]");
    }
}
