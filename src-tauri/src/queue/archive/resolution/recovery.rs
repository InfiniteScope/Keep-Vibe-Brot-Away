//! Under the profile lease, before loading any cards. Validate every source
//! and every computed result before touching a single file. Any completed
//! subset of a prior recovery is safe to encounter again.
use super::*;

struct Replay {
    history: Option<Vec<u8>>,
    queue: Option<Vec<u8>>,
    theme: String,
}

fn required(bytes: Option<&[u8]>) -> anyhow::Result<&[u8]> {
    bytes.ok_or_else(|| anyhow::anyhow!(CONFLICT))
}

impl Journal {
    pub(super) fn validate(&self) -> anyhow::Result<()> {
        let changes_history = self.history.before != Some(self.history.after);
        let valid = match self.first {
            Commit::History => changes_history && self.queue.before.is_some(),
            Commit::Queue(d) => self.queue.before != Some(d) && (d == self.queue.after || changes_history),
        };
        anyhow::ensure!(self.version == 1 && valid && self.queue.before != Some(self.queue.after), CONFLICT);
        self.stats.verify(&serde_json::to_vec(&self.totals)?)
    }

    fn resolved(&self, history: &[u8], queue: &[u8]) -> anyhow::Result<Replay> {
        self.history.verify(history)?;
        let rows: Vec<&RawValue> = serde_json::from_slice(history)?;
        let card: Card = serde_json::from_str(rows.last().ok_or_else(|| anyhow::anyhow!(CONFLICT))?.get())?;
        anyhow::ensure!(matches!(card.status.as_str(), "answered" | "dismissed"), CONFLICT);
        let queue = self.queue.pending(Some(queue), || remaining(queue, &card.id))?;
        Ok(Replay { history: None, queue, theme: card.theme })
    }

    fn inserted(&self, history: Option<&[u8]>, queue: &[u8], first: Digest) -> anyhow::Result<Replay> {
        let mixed = first != self.queue.after && digest(queue) == first;
        if !mixed {
            self.queue.verify(queue)?;
        }
        let rows: Vec<&RawValue> = serde_json::from_slice(queue)?;
        let card: Card = serde_json::from_str(rows.last().ok_or_else(|| anyhow::anyhow!(CONFLICT))?.get())?;
        anyhow::ensure!(card.status == "pending", CONFLICT);
        let queue = if mixed {
            let retired: Card = serde_json::from_str(rows[0].get())?;
            anyhow::ensure!(retired.status == "dismissed" && retired.id != card.id, CONFLICT);
            let clean = serde_json::to_vec(&rows[1..])?;
            self.queue.verify(&clean)?;
            Some(clean)
        } else {
            None
        };
        let history = self.history.pending(history, || {
            if mixed {
                append(history.unwrap_or(b"[]"), rows[0])
            } else {
                // An ordinary first insertion also creates an empty history.
                // A displaced item must have reached history before cleanup.
                anyhow::ensure!(first == self.queue.after && history.is_none(), CONFLICT);
                Ok(b"[]".to_vec())
            }
        })?;
        Ok(Replay { history, queue, theme: card.theme })
    }
}

pub(crate) fn recover_resolution(dir: &Path) -> anyhow::Result<()> {
    if !has_marker(dir)? {
        return Ok(());
    }
    let marker = dir.join(MARKER);
    let raw = store::read_bytes(&marker)?.ok_or_else(|| anyhow::anyhow!(CONFLICT))?;
    let plan: Journal = serde_json::from_slice(&raw).map_err(|_| anyhow::anyhow!(CONFLICT))?;
    plan.validate()?;
    let history = store::read_bytes(&dir.join("history.json"))?;
    let queue = store::read_bytes(&dir.join("queue.json"))?;
    let cooldown = store::read_bytes(&dir.join("cooldown.json"))?;
    let stats = store::read_bytes(&dir.join("stats.json"))?;
    let h = history.as_deref();
    let q = queue.as_deref();
    let before = match plan.first {
        Commit::History => plan.history.matches_before(h),
        Commit::Queue(_) => plan.queue.matches_before(q),
    };
    if before {
        // Killed after staging but before commit. Do not apply any effects.
        anyhow::ensure!(
            plan.history.matches_before(h)
                && plan.queue.matches_before(q)
                && plan.cooldown.matches_before(cooldown.as_deref())
                && plan.stats.matches_before(stats.as_deref()),
            CONFLICT
        );
    } else {
        let replay = match plan.first {
            Commit::History => plan.resolved(required(h)?, required(q)?)?,
            Commit::Queue(first) => plan.inserted(h, required(q)?, first)?,
        };
        let themes = plan.cooldown.pending(cooldown.as_deref(), || {
            let mut values: CooldownMap = cooldown.as_deref().map(serde_json::from_slice).transpose()?.unwrap_or_default();
            values.themes.insert(replay.theme, plan.theme_row);
            Ok(encode(&values)?)
        })?;
        let totals = plan.stats.pending(stats.as_deref(), || Ok(serde_json::to_vec(&plan.totals)?))?;
        // Staging backs up damaged stats but leaves the original in place.
        // The copy may have disappeared or changed while the app was down.
        if totals.is_some()
            && let Some(raw) = stats.as_deref()
            && serde_json::from_slice::<Stats>(raw).is_err()
        {
            File { hash: Some(blake3::hash(raw)), repair: true }.check(dir, "stats")?;
        }
        let writes = [("history.json", replay.history), ("queue.json", replay.queue), ("cooldown.json", themes), ("stats.json", totals)];
        for (name, record) in writes {
            if let Some(bytes) = record {
                let path = dir.join(name);
                store::write_atomic(&path, &bytes)?;
                #[cfg(test)]
                if name == "queue.json" && matches!(plan.first, Commit::Queue(_)) {
                    crate::state::process_tests::checkpoint(&path, "settled");
                }
            }
        }
    }
    fs::remove_file(marker)?;
    Ok(())
}
