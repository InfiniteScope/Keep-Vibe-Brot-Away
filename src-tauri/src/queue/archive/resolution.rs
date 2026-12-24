//! One redo record protects the move between the pending queue and history.
//! The new item is published first. Counters and the affected cooldown then
//! follow under the core lock. The marker contains no card text or paths.
use super::*;
use serde_json::value::to_raw_value;

mod recovery;
pub(crate) use recovery::recover_resolution;
#[cfg(test)]
mod tests;

const MARKER: &str = ".kvba-resolution.json";
const CONFLICT: &str = "卡片恢复记录 .kvba-resolution.json 与本地数据不一致，请保留原件并检查数据目录。";
const MAX_MARKER_BYTES: u64 = 8192;
type Digest = [u8; 32];

fn digest(bytes: &[u8]) -> Digest {
    *blake3::hash(bytes).as_bytes()
}

fn has_marker(dir: &Path) -> anyhow::Result<bool> {
    match fs::symlink_metadata(dir.join(MARKER)) {
        Ok(meta) => {
            anyhow::ensure!(meta.is_file() && meta.len() <= MAX_MARKER_BYTES, CONFLICT);
            Ok(true)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

pub(super) fn ensure_idle(dir: &Path) -> anyhow::Result<()> {
    anyhow::ensure!(!has_marker(dir)?, CONFLICT);
    Ok(())
}

// HashMap traversal changes between processes. The same logical update
// must produce the exact same bytes before and after a restart.
fn encode(cooldown: &CooldownMap) -> serde_json::Result<Vec<u8>> {
    #[derive(Serialize)]
    struct Ordered<'a> {
        themes: BTreeMap<&'a String, &'a ThemeCooldown>,
    }
    serde_json::to_vec(&Ordered { themes: cooldown.themes.iter().collect() })
}

impl CardFiles {
    fn check_metrics(&self, dir: &Path) -> anyhow::Result<()> {
        self.cooldown.check(dir, "cooldown")?;
        self.stats.check(dir, "stats")?;
        Ok(())
    }

    fn write_metrics(&mut self, dir: &Path, cooldown: &[u8], stats: &[u8]) -> anyhow::Result<()> {
        self.cooldown.replace_bytes(&dir.join("cooldown.json"), cooldown)?;
        self.stats.replace_bytes(&dir.join("stats.json"), stats)?;
        self.metrics_unsaved = false;
        Ok(())
    }
}

pub(crate) fn save_metrics(dir: &Path, core: &mut Core) {
    let files = &mut core.card_files;
    let mut save = || {
        ensure_idle(dir)?;
        files.check_metrics(dir)?;
        files.write_metrics(dir, &encode(&core.cooldowns)?, &serde_json::to_vec(&core.stats)?)
    };
    files.metrics_unsaved = save().inspect_err(|e| log::warn!("卡片统计暂未保存，{e}")).is_err();
}

records! { stored
    #[derive(Copy, Clone)] enum Commit { History, Queue(Digest) }
    #[serde(deny_unknown_fields)]
    struct Change { before: Option<Digest>, after: Digest }
    #[serde(deny_unknown_fields)]
    struct Journal {
        first: Commit,
        version: u8, history: Change, queue: Change, cooldown: Change, stats: Change,
        theme_row: ThemeCooldown, totals: Stats,
    }
}

impl Change {
    fn new(file: &File, bytes: &[u8]) -> Self {
        Self { before: file.hash.map(Into::into), after: digest(bytes) }
    }

    fn matches_before(&self, current: Option<&[u8]>) -> bool {
        current.map(digest) == self.before
    }

    fn verify(&self, bytes: &[u8]) -> anyhow::Result<()> {
        anyhow::ensure!(digest(bytes) == self.after, CONFLICT);
        Ok(())
    }

    fn pending(&self, current: Option<&[u8]>, make: impl FnOnce() -> anyhow::Result<Vec<u8>>) -> anyhow::Result<Option<Vec<u8>>> {
        let found = current.map(digest);
        if found == Some(self.after) {
            return Ok(None);
        }
        anyhow::ensure!(found == self.before, CONFLICT);
        let bytes = make()?;
        self.verify(&bytes)?;
        Ok(Some(bytes))
    }
}

struct Staged {
    history: Vec<u8>,
    queue: Vec<u8>,
    cooldown: Vec<u8>,
    stats: Vec<u8>,
}

// Preserve unknown fields on unrelated cards. A mixed legacy queue or a
// pending edit not yet on disk must first reach a restartable baseline.
fn original(file: &File, path: &Path, current: Vec<u8>) -> anyhow::Result<Option<Vec<u8>>> {
    if file.hash == Some(blake3::hash(&current)) || (file.hash.is_none() && current == b"[]") {
        return Ok(Some(current));
    }
    if let Some(bytes) = store::read_bytes(path)?
        && let Ok(cards) = serde_json::from_slice::<Vec<Card>>(&bytes)
        && serde_json::to_vec(&cards)? == current
    {
        return Ok(Some(bytes));
    }
    Ok(None)
}

fn prepare(core: &mut Core, dir: &Path) -> anyhow::Result<(Vec<u8>, Vec<u8>)> {
    ensure_idle(dir)?;
    core.card_files.check_metrics(dir)?;
    let (h, q) = core.card_files.prepare(dir)?;
    let history = original(&core.card_files.history, &h, serde_json::to_vec(&core.history)?)?;
    let queue = original(&core.card_files.queue, &q, serde_json::to_vec(&core.pending().collect_vec())?)?;
    let before = match (history, queue) {
        (Some(h), Some(q)) => (h, q),
        _ => {
            persist(core, dir, &[])?;
            (serde_json::to_vec(&core.history)?, serde_json::to_vec(&core.pending().collect_vec())?)
        }
    };
    let current = encode(&core.cooldowns)?;
    let files = &mut core.card_files;
    if files.cooldown.hash != Some(blake3::hash(&current)) {
        let path = dir.join("cooldown.json");
        let previous: CooldownMap = store::read_bytes(&path)?.and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        if files.cooldown.repair || encode(&previous)? != current {
            files.cooldown.replace_bytes(&path, &current)?;
        }
    }
    Ok(before)
}

fn append(history: &[u8], card: &RawValue) -> anyhow::Result<Vec<u8>> {
    let mut rows: Vec<&RawValue> = serde_json::from_slice(history)?;
    rows.push(card);
    rows.drain(..rows.len().saturating_sub(HISTORY_MAX));
    Ok(serde_json::to_vec(&rows)?)
}

impl Staged {
    fn record(&self, dir: &Path, files: &CardFiles, first: Commit, row: &ThemeCooldown, totals: &Stats) -> anyhow::Result<()> {
        let journal = Journal {
            version: 1,
            first,
            history: Change::new(&files.history, &self.history),
            queue: Change::new(&files.queue, &self.queue),
            cooldown: Change::new(&files.cooldown, &self.cooldown),
            stats: Change::new(&files.stats, &self.stats),
            theme_row: row.clone(),
            totals: totals.clone(),
        };
        journal.validate()?;
        let bytes = serde_json::to_vec(&journal)?;
        anyhow::ensure!(bytes.len() as u64 <= MAX_MARKER_BYTES, CONFLICT);
        store::backup_checked(&dir.join(MARKER), &bytes)?;
        Ok(())
    }

    fn publish(&self, dir: &Path, files: &mut CardFiles, insertion: Option<&[u8]>) -> anyhow::Result<()> {
        let (history, queue) = (dir.join("history.json"), dir.join("queue.json"));
        let result = match insertion {
            Some(bytes) => files.queue.replace_bytes(&queue, bytes),
            None => files.history.replace_bytes(&history, &self.history),
        };
        if let Err(e) = result {
            recover_resolution(dir)?;
            return Err(e);
        }
        // The action is committed. Never invite a duplicate submission.
        // A full disk leaves the marker blocking subsequent saves until restart.
        let mut finish = || -> anyhow::Result<()> {
            files.history.replace_bytes(&history, &self.history)?;
            files.queue.replace_bytes(&queue, &self.queue)?;
            #[cfg(test)]
            if insertion.is_some_and(|bytes| bytes != self.queue) {
                crate::state::process_tests::checkpoint(&queue, "settled");
            }
            files.write_metrics(dir, &self.cooldown, &self.stats)?;
            fs::remove_file(dir.join(MARKER))?;
            Ok(())
        };
        files.unsaved = finish().inspect_err(|e| log::warn!("卡片已保存，重启后将继续恢复。{e}")).is_err();
        Ok(())
    }
}

fn stage(core: &mut Core, dir: &Path, card: &Card, action: &Resolution) -> anyhow::Result<(Staged, CooldownMap, Stats)> {
    let (history, pending) = prepare(core, dir)?;
    let (mut cooldown, mut stats, now) = (core.cooldowns.clone(), core.stats.clone(), now_ts());
    stats.roll_to_today();
    if matches!(action, Resolution::Mute) {
        cooldown.mute(&card.theme, now);
    } else {
        let unsatisfied = card.answer.contains(UNSATISFIED_MARK);
        stats.answers = stats.answers.saturating_add(1);
        stats.unsatisfied = stats.unsatisfied.saturating_add(u64::from(unsatisfied));
        cooldown.note_answer(&card.theme, unsatisfied, now);
    }
    let staged = Staged {
        history: append(&history, to_raw_value(card)?.as_ref())?,
        queue: remaining(&pending, &card.id)?,
        cooldown: encode(&cooldown)?,
        stats: serde_json::to_vec(&stats)?,
    };
    staged.record(dir, &core.card_files, Commit::History, &cooldown.themes[&card.theme], &stats)?;
    Ok((staged, cooldown, stats))
}

pub(super) fn commit(core: &mut Core, dir: &Path, card: &Card, action: &Resolution) -> anyhow::Result<()> {
    let (staged, cooldown, stats) = stage(core, dir, card, action)?;
    staged.publish(dir, &mut core.card_files, None)?;
    core.cooldowns = cooldown;
    core.stats = stats;
    Ok(())
}

pub(super) fn insert(
    core: &mut Core, dir: &Path, card: &Card, retired: Option<&Card>, cooldown: &CooldownMap, stats: &Stats,
) -> anyhow::Result<()> {
    let (staged, mixed) = stage_insert(core, dir, card, retired, cooldown, stats)?;
    staged.publish(dir, &mut core.card_files, Some(mixed.as_deref().unwrap_or(&staged.queue)))
}

fn stage_insert(
    core: &mut Core, dir: &Path, card: &Card, retired: Option<&Card>, cooldown: &CooldownMap, stats: &Stats,
) -> anyhow::Result<(Staged, Option<Vec<u8>>)> {
    anyhow::ensure!(card.status == "pending" && valid_card(card), CONFLICT);
    let (mut history, queue) = prepare(core, dir)?;
    let (old, new) = (retired.map(to_raw_value).transpose()?, to_raw_value(card)?);
    let mut rows: Vec<&RawValue> = serde_json::from_slice(&queue)?;
    // For P0 displacement, publish the dismissed item and its replacement
    // together in the supported mixed-queue format. Only retire the first
    // row after the history file contains it.
    if let Some(row) = old.as_deref() {
        *rows.first_mut().ok_or_else(|| anyhow::anyhow!(CONFLICT))? = row;
        history = append(&history, row)?;
    }
    rows.push(&new);
    let mixed = old.is_some().then(|| serde_json::to_vec(&rows)).transpose()?;
    let staged = Staged {
        history,
        queue: serde_json::to_vec(&rows[usize::from(old.is_some())..])?,
        cooldown: encode(cooldown)?,
        stats: serde_json::to_vec(stats)?,
    };
    let first = mixed.as_deref().unwrap_or(&staged.queue);
    staged.record(dir, &core.card_files, Commit::Queue(digest(first)), &cooldown.themes[&card.theme], stats)?;
    Ok((staged, mixed))
}

fn remaining(queue: &[u8], answered: &str) -> anyhow::Result<Vec<u8>> {
    #[derive(Deserialize)]
    struct Identity {
        id: String,
    }
    // Reuse the original JSON for unrelated cards, including fields with
    // presentation-only serde rules.
    let rows: Vec<&RawValue> = serde_json::from_slice(queue)?;
    let count = rows.len();
    let mut kept = Vec::with_capacity(count);
    for row in rows {
        if serde_json::from_str::<Identity>(row.get())?.id != answered {
            kept.push(row);
        }
    }
    anyhow::ensure!(kept.len() + 1 == count, CONFLICT);
    Ok(serde_json::to_vec(&kept)?)
}
