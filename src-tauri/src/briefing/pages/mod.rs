//! Optional, per-project encrypted RSS delivery to a dedicated Pages site.
//! The network worker never waits in the event path or holds a writer across I/O.
mod crypto;
mod github;

use super::*;
use mobile::Plan;
use std::sync::Weak;
use tokio::sync::Notify;

const INTERVAL: i64 = 7 * 60;
const INVALID_REPO: &str = "请填写独立的 GitHub 项目仓库，格式为 用户名/仓库名。";

fn valid_repo(repo: &str) -> bool {
    let Some((owner, name)) = repo.split_once('/') else { return false };
    let allowed = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_');
    return_if!(!(1..=39).contains(&owner.len()) || !(1..=100).contains(&name.len()), false);
    let user = owner.trim_matches('-') == owner && !owner.contains("--") && owner.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    user && name.bytes().all(allowed) && name.trim_matches('.') == name && !name.to_ascii_lowercase().ends_with(".github.io")
}

fn site_url(repo: &str) -> String {
    let (owner, name) = repo.split_once('/').unwrap_or_default();
    format!("https://{}.github.io/{name}/", owner.to_ascii_lowercase())
}

records! { sealed derive(Clone, PartialEq, Eq)
    struct Receipt {
        sha: String, digest: String, seq: u64, sent: Time, #[serde(default)] marks: Vec<(String, String)>,
    }
    pub(super) struct Channel {
        repo: String, id: String, wrapped: crate::crypto::Wrapped, receipt: Option<Receipt>,
        #[serde(skip)] settled_alert: bool,
    }
}

fn edition_mark(e: &mobile::Edition) -> (String, String) {
    let content = format!("{}|{}|{}|{}|{}", e.id, e.due, e.learning(), e.reading.title, e.reading.html());
    (e.unit.clone(), digest(content.as_bytes()))
}

impl Plan<'_> {
    fn marks(&self, alias: &str) -> Vec<(String, String)> {
        std::iter::once((String::new(), digest(alias.as_bytes()))).chain(self.ready.iter().copied().map(edition_mark)).collect()
    }
}

impl Channel {
    pub(super) fn new(project: &str, repo: String) -> Result<Self> {
        reject_if!(!valid_repo(&repo), INVALID_REPO);
        let id = super::nonce();
        let wrapped = crypto::wrap(project, &repo, &id)?;
        Ok(Self { repo, id, wrapped, receipt: None, settled_alert: false })
    }

    pub(super) fn observe_recoveries(&mut self, snapshot: &CognitionSnapshot, editions: &[mobile::Edition]) {
        self.settled_alert = false;
        let Some(receipt) = &self.receipt else { return };
        for digest in snapshot.project.checks.digests.values() {
            for group in &digest.groups {
                if !group.open.iter().all(|a| digest.fixed.contains(&a.key)) || !receipt.marks.iter().any(|(unit, _)| *unit == group.unit) {
                    continue;
                }
                // An unreleased update still has its alert in the full set,
                // even when it falls outside the selected 50. Match the exact
                // receipt to exclude unrelated editions from the same turn.
                let Some((alert, _)) = mobile::retained_alert(&snapshot.project_key, group) else { continue };
                if !editions.iter().any(|e| e.id == alert.id) && receipt.marks.contains(&edition_mark(&alert)) {
                    self.settled_alert = true;
                    return;
                }
            }
        }
    }

    fn record_publication(&mut self, receipt: Receipt) {
        self.receipt = Some(receipt);
        self.settled_alert = false;
    }
    queries! {
        pub(super) valid(&self) -> bool = valid_repo(&self.repo) && hex(&self.id, 32) && self.wrapped.ciphertext.len() == 48
            && self.receipt.as_ref().is_none_or(|r| (1..i64::MAX as u64).contains(&r.seq) && hex(&r.sha, 40) && hex(&r.digest, 64));
        pub(super) preview(&self, plan: &Plan<'_>) -> Value = plan.preview(site_url(&self.repo), Some(&self.repo));
        pub(super) pair(&self, key: &str) -> Result<qr::Code> = qr::encode(self.pairing_text(key)?);
    }
}

queries! { digest(data: &[u8]) -> String = blake3::hash(data).to_hex().to_string(); }

records! {runtime pub(super) struct Publisher(Mutex<Option<Job>>); }

records! {resource struct Job { id: String, wake: Arc<Notify>, phase: Arc<Mutex<Phase>>, task: tauri::async_runtime::JoinHandle<()> } }

impl Drop for Job {
    fn drop(&mut self) {
        self.task.abort();
    }
}

records! { output
    #[derive(Clone, Copy, Default)] #[serde(rename_all = "camelCase", tag = "state")]
    enum Phase { #[default] Idle, Publishing, Queued { until: Time }, Error { error: &'static str } }
}

impl Publisher {
    pub(super) fn status(&self, channel: &Channel) -> Value {
        let phase = self.0.lock().as_ref().filter(|j| j.id == channel.id).map(|j| *j.phase.lock()).unwrap_or_default();
        json!({
            "repo":channel.repo, "site":site_url(&channel.repo), "delivery":phase,
            "sentAt":channel.receipt.as_ref().map(|r| r.sent),
            "revision":channel.receipt.as_ref().map_or(0, |r| r.seq)
        })
    }

    pub(super) fn schedule(&self, project: &Arc<Project>) {
        let mut current = self.0.lock();
        let id = project.view().and_then(|book| book.pages.as_ref().map(|c| c.id.clone()));
        return_if!(let Some(job) = current.as_ref().filter(|job| Some(&job.id) == id.as_ref()), job.wake.notify_one());
        *current = id.map(|id| {
            let (wake, phase) = (Arc::new(Notify::new()), Arc::new(Mutex::new(Phase::Idle)));
            let task = spawn(deliver(Arc::downgrade(project), id.clone(), wake.clone(), phase.clone()));
            Job { id, wake, phase, task }
        });
    }
}

async fn deliver(project: Weak<Project>, id: String, wake: Arc<Notify>, phase: Arc<Mutex<Phase>>) {
    loop {
        let Some(p) = project.upgrade() else { return };
        let result = p.publish_pages(&id, &phase).await;
        drop(p);
        let (state, delay) = match result {
            Ok(Some(0)) => continue,
            Ok(Some(seconds)) => (Phase::Queued { until: Utc::now() + chrono::Duration::seconds(seconds as i64) }, Some(seconds)),
            Ok(None) | Err(CANCELLED) => (Phase::Idle, None),
            Err(error) => (Phase::Error { error }, None),
        };
        *phase.lock() = state;
        if let Some(seconds) = delay {
            let _ = tokio::time::timeout(Duration::from_secs(seconds), wake.notified()).await;
        } else {
            wake.notified().await;
        }
    }
}

enum Publication<'a> {
    Wait(Option<u64>),
    Send { channel: &'a Channel, seq: u64, xml: String, hash: String, marks: Vec<(String, String)> },
}

impl Project {
    fn publication<'a>(&self, book: &'a Book, id: &str, now: Time) -> Result<Publication<'a>> {
        let channel = book.pages.as_ref().filter(|c| c.id == id).ok_or(CANCELLED)?;
        let plan = self.plan(book, now);
        let xml = plan.xml(&book.preferences.alias);
        let hash = digest(xml.as_bytes());
        let wake = plan.next.map(|due| ((due - now).num_milliseconds().max(1) as u64).div_ceil(1000));
        return_if!(channel.receipt.as_ref().is_some_and(|r| r.digest == hash), Ok(Publication::Wait(wake)));
        let (marks, seq) = (plan.marks(&book.preferences.alias), channel.receipt.as_ref().map_or(1, |r| r.seq + 1));
        if let Some(receipt) = &channel.receipt {
            let fresh = marks.iter().skip(1).any(|m| !receipt.marks.contains(m));
            // Eviction from the local window alone must not create a new edition.
            // A verified correction to a published alert still matters even
            // after the retry and original failure both leave that window.
            let mut removed = receipt.marks.iter().filter(|m| !marks.contains(m));
            let gone = |id| !book.items.iter().any(|i| i.source_refs.first() == Some(id));
            let smaller = marks.len() < receipt.marks.len() && marks.first() == receipt.marks.first();
            return_if!(!fresh && !channel.settled_alert && smaller && removed.all(|(id, _)| gone(id)), Ok(Publication::Wait(wake)));
            let delay = INTERVAL - (now - receipt.sent).num_seconds().max(0);
            return_if!(delay > 0 && !fresh, Ok(Publication::Wait(Some(wake.unwrap_or(u64::MAX).min(delay as u64)))));
        }
        Ok(Publication::Send { channel, seq, xml, hash, marks })
    }

    // None = up to date. Some(n) = recheck the newest authorized snapshot in n seconds.
    async fn publish_pages(&self, id: &str, phase: &Mutex<Phase>) -> Result<Option<u64>> {
        let book = self.view().ok_or(UNAVAILABLE)?;
        let (channel, seq, xml, hash, marks) = match self.publication(&book, id, Utc::now())? {
            Publication::Wait(wake) => return Ok(wake),
            Publication::Send { channel, seq, xml, hash, marks } => (channel, seq, xml, hash, marks),
        };
        *phase.lock() = Phase::Publishing;
        let encrypted = channel.encrypt(&book.key, seq, xml.as_bytes())?;
        github::preflight(&channel.repo).await?;
        let latest = self.checked_view()?;
        reject_if!(latest.pages.as_ref() != Some(channel), CANCELLED);
        return_if!(self.plan(&latest, Utc::now()).xml(&latest.preferences.alias) != xml, Ok(Some(0)));
        let (sha, recovered) = channel.put(&book.key, seq, &encrypted).await?;
        let digest = recovered.as_deref().map_or_else(|| hash.clone(), digest);
        let marks = if hash == digest { marks } else { vec![] };
        let _lock = self.writer.lock();
        let mut next = (*self.view().ok_or(CANCELLED)?).clone();
        reject_if!(next.pages.as_ref() != Some(channel), CANCELLED);
        next.pages.as_mut().unwrap().record_publication(Receipt { sha, digest, seq, sent: Utc::now(), marks });
        self.save(next)?;
        Ok(Some(0))
    }
}

#[cfg(test)]
mod tests;
