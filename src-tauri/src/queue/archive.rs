//! History is the commit record for a user's answer. The pending list may
//! lag it after an interrupted write, but must never resurrect that answer.
use super::*;
use serde_json::value::RawValue;

#[derive(Default)]
struct File {
    hash: Option<blake3::Hash>,
    repair: bool,
}

#[derive(Default)]
pub(crate) struct CardFiles {
    history: File,
    queue: File,
    before_repair: Option<Vec<Card>>,
    blocked: bool,
    unsaved: bool,
    recovered: bool,
}

impl File {
    fn load(&mut self, path: &Path, withheld: &mut HashSet<String>) -> anyhow::Result<Vec<Card>> {
        let Some(bytes) = store::read_bytes(path)? else { return Ok(Vec::new()) };
        self.hash = Some(blake3::hash(&bytes));
        // An unreadable array is different from an individual record with
        // a wrong field type. Only the latter can be safely isolated.
        let rows: Vec<&RawValue> = serde_json::from_slice(&bytes)?;
        let mut valid = Vec::with_capacity(rows.len());
        for row in rows {
            match serde_json::from_str::<Card>(row.get()) {
                Ok(c)
                    if !c.id.trim().is_empty()
                        && (0..=253402300799).contains(&c.created_at)
                        && c.insight.as_ref().is_none_or(|i| i.confidence.is_finite()) =>
                {
                    valid.push(c)
                }
                _ => {
                    self.repair = true;
                    #[derive(Deserialize)]
                    struct Identity {
                        id: String,
                    }
                    if let Ok(identity) = serde_json::from_str::<Identity>(row.get()) {
                        withheld.insert(identity.id);
                    }
                }
            }
        }
        Ok(valid)
    }

    fn check(&self, dir: &Path, name: &str) -> anyhow::Result<PathBuf> {
        let path = dir.join(format!("{name}.json"));
        let current = store::read_bytes(&path)?;
        anyhow::ensure!(current.as_deref().map(blake3::hash) == self.hash, "{name}.json 已在外部更改，请检查原文件后重启。");
        if self.repair
            && let Some(bytes) = current
        {
            store::backup_checked(&dir.join(format!("{name}.invalid-{}.json", short_id(&bytes, 16))), &bytes)?;
        }
        Ok(path)
    }

    fn replace(&mut self, path: &Path, cards: &[&Card]) -> anyhow::Result<()> {
        let bytes = serde_json::to_vec(cards)?;
        let hash = Some(blake3::hash(&bytes));
        if self.hash != hash {
            match store::write_atomic(path, &bytes) {
                Ok(()) => {}
                Err(e @ store::CognitionStoreError::Durability { .. }) => log::error!("卡片已替换，断电后是否保留尚未确认。{e}"),
                Err(e) => return Err(e.into()),
            }
            self.hash = hash;
            self.repair = false;
        }
        Ok(())
    }
}

pub(crate) fn restore_cards(core: &mut Core, dir: &Path, now: i64) {
    let files = &mut core.card_files;
    let mut withheld = HashSet::new();
    let history = files.history.load(&dir.join("history.json"), &mut withheld);
    let pending = files.queue.load(&dir.join("queue.json"), &mut withheld);
    files.recovered = files.history.repair || files.queue.repair;
    files.blocked = history.is_err() || pending.is_err();
    if files.blocked {
        log::error!("卡片历史或队列无法读取，已暂停写入两份文件。请检查 history.json 和 queue.json 后重启。");
    } else if files.recovered {
        log::warn!("卡片文件含无效记录，已隔离。重写前会核对并备份原文。");
    }
    let mut seen = HashSet::new();
    let can_resume = history.is_ok();
    core.history.extend(history.unwrap_or_default().into_iter().filter(|c| seen.insert(c.id.clone())));
    // Some old queues held a pending and an archived version of one card
    // in either order. Retired copies always win, regardless of position.
    let (retired, mut pending): (Vec<_>, Vec<_>) = pending.unwrap_or_default().into_iter().partition(|c| c.status != "pending");
    let legacy = core.history.len();
    core.history.extend(retired.into_iter().filter(|c| seen.insert(c.id.clone())));
    if can_resume {
        seen.extend(withheld);
        let count = pending.len();
        pending.retain(|c| seen.insert(c.id.clone()) && now.saturating_sub(c.created_at) <= TTL_SECS);
        if count != pending.len() {
            // Remove stale pending copies before dropping their last marker
            // (a damaged row or an old, about-to-be-evicted history entry).
            // Keep legacy answers here until the history write succeeds.
            files.before_repair = Some(core.history[legacy..].iter().chain(&pending).cloned().collect());
        }
        core.queue.extend(pending);
    }
}

impl CardFiles {
    pub(crate) fn warning(&self) -> Option<&'static str> {
        if self.blocked {
            Some("卡片文件无法完整读取，已暂停保存。请备份并检查 history.json 和 queue.json 后重启。")
        } else if self.unsaved {
            Some("卡片记录未完全保存。请检查 history.json、queue.json 和目录写入权限。")
        } else if self.recovered {
            Some("部分卡片记录损坏，已单独隔离。重写前会在本机保留原文件副本。")
        } else {
            None
        }
    }

    fn prepare(&mut self, dir: &Path) -> anyhow::Result<(PathBuf, PathBuf)> {
        anyhow::ensure!(!self.blocked, "卡片文件无法完整读取，已保留原文件。");
        self.unsaved = true;
        let history_path = self.history.check(dir, "history")?;
        let queue_path = self.queue.check(dir, "queue")?;
        if let Some(old) = &self.before_repair {
            self.queue.replace(&queue_path, &old.iter().collect_vec())?;
            self.before_repair = None;
        }
        Ok((history_path, queue_path))
    }

    fn write(&mut self, dir: &Path, history: &[&Card], pending: &[&Card], resolving: bool) -> anyhow::Result<()> {
        let (history_path, queue_path) = self.prepare(dir)?;
        self.history.replace(&history_path, history)?;
        if let Err(e) = self.queue.replace(&queue_path, pending) {
            if !resolving {
                return Err(e);
            }
            log::warn!("回答已归档，待答队列将在下次保存时重试。{e}");
            return Ok(());
        }
        self.unsaved = false;
        Ok(())
    }
}

// Stage the next history without removing a pending card or counting a
// response until its durable copy exists. Both files share the core lock.
pub(super) fn persist(core: &mut Core, dir: &Path, resolving: Option<&Card>) -> anyhow::Result<()> {
    let skip = if resolving.is_some() { (core.history.len() + 1).saturating_sub(HISTORY_MAX) } else { 0 };
    let history = core.history.iter().skip(skip).chain(resolving).collect_vec();
    let pending = core.queue.iter().filter(|c| c.status == "pending" && resolving.is_none_or(|r| c.id != r.id)).collect_vec();
    core.card_files.write(dir, &history, &pending, resolving.is_some()).inspect_err(|e| log::error!("卡片保存失败，{e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interruption_on_either_side_of_history_repair_cannot_revive_an_answer() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let now = now_ts();
        let pending = |id: &str| Card { id: id.into(), status: "pending".into(), created_at: now, ..Default::default() };
        let answered = Card { status: "answered".into(), answer: "kept".into(), ..pending("legacy") };
        fs::write(dir.join("history.json"), br#"[{"id":"old","status":"answered","answer":12}]"#).unwrap();
        crate::state::write_json(dir.join("queue.json"), &[pending("old"), pending("legacy"), pending("fresh"), answered]).unwrap();
        let restart = || {
            let c = crate::state::load_persisted(dir).unwrap().0;
            assert_eq!(c.pending().map(|c| c.id.as_str()).collect_vec(), ["fresh"]);
            assert_eq!(c.history.iter().map(|c| c.answer.as_str()).collect_vec(), ["kept"]);
            c
        };
        let mut core = restart();
        let (history, _) = core.card_files.prepare(dir).unwrap();
        restart();
        core.card_files.history.replace(&history, &core.history.iter().collect_vec()).unwrap();
        restart();
        persist_queue(&mut core, dir).unwrap();
        restart();
    }
}
