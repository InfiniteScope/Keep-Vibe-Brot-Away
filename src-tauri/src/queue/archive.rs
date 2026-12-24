//! History is the commit record for a user's answer. The pending list may
//! lag it after an interrupted write, but must never resurrect that answer.
use super::*;
use crate::state::Stats;
use serde_json::value::RawValue;

mod resolution;
pub(crate) use resolution::{recover_resolution, save_metrics};

fn valid_card(card: &Card) -> bool {
    !card.id.trim().is_empty()
        && matches!(card.status.as_str(), "pending" | "answered" | "dismissed" | "stale" | "read")
        && (0..=253402300799).contains(&card.created_at)
        && card.insight.as_ref().is_none_or(|i| i.confidence.is_finite())
}

#[derive(Default)]
struct File {
    hash: Option<blake3::Hash>,
    repair: bool,
}

#[derive(Default)]
pub(crate) struct CardFiles {
    pub(super) active_prompts: HashSet<String>,
    history: File,
    queue: File,
    cooldown: File,
    stats: File,
    before_repair: Option<Vec<Card>>,
    blocked: bool,
    unsaved: bool,
    metrics_unsaved: bool,
    recovered: bool,
}

impl File {
    fn read(&mut self, path: &Path) -> anyhow::Result<Option<Vec<u8>>> {
        let bytes = store::read_bytes(path)?;
        self.hash = bytes.as_deref().map(blake3::hash);
        Ok(bytes)
    }

    fn metric<T: serde::de::DeserializeOwned>(&mut self, path: &Path, default: impl FnOnce() -> T) -> T {
        let parsed = self.read(path).and_then(|bytes| Ok(bytes.map(|b| serde_json::from_slice(&b)).transpose()?));
        if parsed.is_err() {
            self.repair = true;
            log::warn!("卡片统计或主题冷却无法读取。重写前会核对并备份原文件。");
        }
        parsed.ok().flatten().unwrap_or_else(default)
    }

    fn load(&mut self, path: &Path, withheld: &mut HashSet<String>) -> anyhow::Result<Vec<Card>> {
        let Some(bytes) = self.read(path)? else { return Ok(Vec::new()) };
        // An unreadable array is different from an individual record with
        // a wrong field type. Only the latter can be safely isolated.
        let rows: Vec<&RawValue> = serde_json::from_slice(&bytes)?;
        let mut valid = Vec::with_capacity(rows.len());
        for row in rows {
            match serde_json::from_str::<Card>(row.get()) {
                Ok(c) if valid_card(&c) => valid.push(c),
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
        self.replace_bytes(path, &serde_json::to_vec(cards)?)
    }

    fn replace_bytes(&mut self, path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
        let hash = Some(blake3::hash(bytes));
        if self.hash != hash {
            match store::write_atomic(path, bytes) {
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

pub(crate) fn restore_cards(core: &mut Core, dir: &Path, now: i64) -> (HashSet<String>, HashSet<String>) {
    let files = &mut core.card_files;
    let mut withheld = HashSet::new();
    let history = files.history.load(&dir.join("history.json"), &mut withheld);
    let pending = files.queue.load(&dir.join("queue.json"), &mut withheld);
    core.cooldowns = files.cooldown.metric(&dir.join("cooldown.json"), CooldownMap::default);
    core.stats = files.stats.metric(&dir.join("stats.json"), Stats::today);
    files.recovered = files.history.repair || files.queue.repair || files.cooldown.repair || files.stats.repair;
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
        let count = pending.len();
        pending.retain(|c| !withheld.contains(&c.id) && seen.insert(c.id.clone()) && now.saturating_sub(c.created_at) <= TTL_SECS);
        if count != pending.len() {
            // Remove stale pending copies before dropping their last marker
            // (a damaged row or an old, about-to-be-evicted history entry).
            // Keep legacy answers here until the history write succeeds.
            files.before_repair = Some(core.history[legacy..].iter().chain(&pending).cloned().collect());
        }
        core.queue.extend(pending);
    }
    core.last_card_at = core.queue.iter().chain(&core.history).map(|c| c.created_at).filter(|t| *t <= now).max();
    // A pending card expires earlier than a deferred request. Its ID is
    // still proof that delivery committed before a crash.
    (seen, withheld)
}

impl CardFiles {
    pub(crate) fn retry_blocked(&self) -> bool {
        self.blocked || self.unsaved || self.metrics_unsaved
    }

    pub(crate) fn warning(&self) -> Option<&'static str> {
        if self.blocked {
            Some("卡片文件无法完整读取，已暂停保存。请备份并检查 history.json 和 queue.json 后重启。")
        } else if self.unsaved || self.metrics_unsaved {
            Some("卡片或统计未完全保存。请检查数据目录与写入权限，修复后重启。")
        } else if self.recovered {
            Some("部分卡片记录损坏，已单独隔离。重写前会在本机保留原文件副本。")
        } else {
            None
        }
    }

    fn prepare(&mut self, dir: &Path) -> anyhow::Result<(PathBuf, PathBuf)> {
        anyhow::ensure!(!self.blocked, "卡片文件无法完整读取，已保留原文件。");
        self.unsaved = true;
        resolution::ensure_idle(dir)?;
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
            log::warn!("卡片已归档，待答队列将在下次保存时重试。{e}");
            return Ok(());
        }
        self.unsaved = false;
        Ok(())
    }
}

pub(super) fn insert(core: &mut Core, dir: &Path, card: &Card, retired: Option<&Card>, cooldown: &CooldownMap, stats: &Stats) -> bool {
    if let Err(e) = resolution::insert(core, dir, card, retired, cooldown, stats) {
        core.card_files.unsaved = true;
        log::error!("卡片未能入队，{e}");
        return false;
    }
    true
}

pub(super) fn resolve(core: &mut Core, dir: &Path, card: &Card, action: &Resolution) -> anyhow::Result<()> {
    match action {
        Resolution::Read | Resolution::Skip => persist(core, dir, std::slice::from_ref(card)),
        Resolution::Answer(_) | Resolution::Mute => resolution::commit(core, dir, card, action).inspect_err(|error| {
            core.card_files.unsaved = true;
            log::error!("卡片保存失败，{error}");
        }),
    }
}

// Stage the next history before removing any pending cards. A sweep retires
// its entire batch in one history replacement.
pub(super) fn persist(core: &mut Core, dir: &Path, retiring: &[Card]) -> anyhow::Result<()> {
    let skip = if retiring.is_empty() { 0 } else { (core.history.len() + retiring.len()).saturating_sub(HISTORY_MAX) };
    let history = core.history.iter().chain(retiring).skip(skip).collect_vec();
    let pending = core.queue.iter().filter(|c| c.status == "pending" && !retiring.iter().any(|r| c.id == r.id)).collect_vec();
    core.card_files.write(dir, &history, &pending, !retiring.is_empty()).inspect_err(|e| log::error!("卡片保存失败，{e}"))
}

pub(super) fn prompt(core: &mut Core, dir: &Path, card: &Card) -> anyhow::Result<bool> {
    let current = |c: &Card| c.id == card.id && c.answer == card.answer && c.optimized_prompt == PROMPT_PENDING_MARK;
    let Some(index) = core.history.iter().position(current) else { return Ok(false) };
    let mut next = core.history[index].clone();
    next.optimized_prompt.clone_from(&card.optimized_prompt);
    let mut history = core.history.iter().collect_vec();
    history[index] = &next;
    let pending = core.queue.iter().filter(|c| c.status == "pending").collect_vec();
    core.card_files.write(dir, &history, &pending, true)?;
    core.history[index] = next;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_prompt_can_publish_only_after_committing_the_original_answer() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let mut core = Core::empty(Settings::default());
        let mut card = Card::pending("one".into(), "event".into(), false);
        card.kind = "review".into();
        card.text = "original".into();
        core.queue.push_back(card.clone());
        let mut updated = queue::resolve(&mut core, dir, &card.id, Resolution::Answer("不满意".into())).unwrap();
        updated.optimized_prompt = "saved".into();
        updated.text = "irrelevant".into();
        let path = dir.join("history.json");
        let original = fs::read(&path).unwrap();
        fs::write(&path, b"external").unwrap();
        assert!(prompt(&mut core, dir, &updated).is_err());
        assert_eq!(core.history[0].optimized_prompt, PROMPT_PENDING_MARK);
        assert_eq!(fs::read(&path).unwrap(), b"external");
        fs::write(path, original).unwrap();
        assert!(prompt(&mut core, dir, &updated).unwrap());
        updated.optimized_prompt = "late".into();
        assert!(!prompt(&mut core, dir, &updated).unwrap());
        let loaded = crate::state::load_persisted(dir).unwrap().0;
        assert_eq!(loaded.history[0].optimized_prompt, "saved");
        assert_eq!(loaded.history[0].text, "original");
        assert_eq!(loaded.stats.answers, 1);
    }

    #[test]
    fn an_unknown_card_status_cannot_confirm_delivery_or_silently_lose_the_original() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("queue.json");
        let id = "batch-unknown";
        let damaged = Card { id: id.into(), status: "pennding".into(), created_at: now_ts(), ..Default::default() };
        crate::state::write_json(&path, &[damaged]).unwrap();
        let original = fs::read(&path).unwrap();
        let mut core = Core::default();
        let (committed, withheld) = restore_cards(&mut core, temp.path(), now_ts());
        assert!(!committed.contains(id) && withheld.contains(id));
        assert!(core.history.is_empty() && core.queue.is_empty());
        assert_eq!(fs::read(&path).unwrap(), original);
    }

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
