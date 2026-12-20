//! Only a timely, non-overlapping local turn has an opening boundary.
//! A missing start can still yield a verified commit-time interval for
//! historical lookup, never proof that a particular person made the edit.
use super::*;
use crate::workunit::git;
use tokio::sync::oneshot;

records! { derive(Debug, PartialEq, Eq)
    #[serde(tag="kind")]
    pub(crate) enum Start {
        Observed { head:String, dirty:bool },
        Missing, Late, Shared, Moved, Uncertain, Disconnected,
    }
}

pub(crate) struct Opening {
    id: String,
    at: i64,
    shared: bool,
    rx: oneshot::Receiver<Start>,
}

async fn still_at(project: &str, head: &str) -> bool {
    commits::oid(head)
        && git::bounded(project, &["rev-parse", "--verify", "HEAD"], &[], 128, 3)
            .await
            .is_some_and(|o| std::str::from_utf8(&o).is_ok_and(|s| s.trim() == head))
}

pub(super) async fn start(project: &str, at: i64) -> Start {
    if now_ts().abs_diff(at) > 5 {
        return Start::Late;
    }
    let Some((head, dirty)) = boundary(project).await else { return Start::Uncertain };
    if !still_at(project, &head).await {
        return Start::Moved;
    }
    if now_ts().abs_diff(at) > 5 {
        return Start::Late;
    }
    Start::Observed { head, dirty }
}

async fn boundary(project: &str) -> Option<(String, bool)> {
    crate::codex::validate_project(project).ok()?;
    let meta = git::bounded(project, &["rev-parse", "--show-toplevel", "HEAD"], &[], 8192, 3).await?;
    let (root, head) = std::str::from_utf8(&meta).ok()?.lines().collect_tuple()?;
    if !crate::codex::same_root(root, project) || !commits::oid(head) {
        return None;
    }
    let status =
        git::bounded(project, &["status", "--porcelain=v1", "-z", "--untracked-files=normal", "--ignore-submodules=all"], &[], 256 * 1024, 3)
            .await?;
    Some((head.into(), !status.is_empty()))
}

impl Opening {
    pub(crate) fn update(state: &Arc<AppState>, live: &mut ProjectLive, event: &NormalizedEvent) {
        if !matches!(event.event_type.as_str(), "turn.started" | "turn.aborted") {
            return;
        }
        let key = event.activity_key();
        let open = &mut live.openings;
        open.remove(&key);
        open.retain(|_, v| event.ts.saturating_sub(v.at) <= 86400);
        if event.event_type == "turn.aborted" {
            return;
        }
        for prior in open.values_mut() {
            prior.shared = true;
        }
        if open.len() >= 16 {
            return;
        }
        let (tx, rx) = oneshot::channel();
        let (path, at, state) = (event.project_path.clone(), event.ts, state.clone());
        open.insert(key, Self { id: event.id.clone(), at, shared: !open.is_empty(), rx });
        spawn(async move {
            if !tx.is_closed() && state.core.lock().settings.codex_project.as_ref() == Some(&path) {
                let _ = tx.send(start(&path, at).await);
            }
        });
    }

    pub(crate) fn close(live: &mut ProjectLive, event: &NormalizedEvent, events: &[NormalizedEvent], linked_since: Option<i64>) -> Start {
        let open = live.openings.remove(&event.activity_key());
        if let Some(since) = linked_since.filter(|at| *at > 0) {
            let first = events.first().map_or(event.ts, |e| e.ts).min(event.active_since());
            if first < since || (first == since && open.is_none()) {
                return Start::Disconnected;
            }
        }
        let Some(mut open) = open else { return Start::Missing };
        if open.shared {
            return Start::Shared;
        }
        if !events.first().is_some_and(|e| e.id == open.id && e.event_type == "turn.started") {
            return Start::Missing;
        }
        // No waiting: a result delivered after the end cannot be a baseline.
        open.rx.try_recv().unwrap_or(Start::Late)
    }
}

pub(crate) async fn finish(project: &str, unit: &mut WorkUnit, prior: Option<&WorkUnit>, mut start: Start) {
    let end = &unit.change_set;
    if end.complete_review().is_none() {
        return;
    }
    let Some(head) = end.base_ref.as_deref() else { return };
    if !still_at(project, head).await {
        unit.change_set.collection_error = Some("采集期间提交位置发生变化，需重新核对。".into());
        if let Some(r) = &mut unit.change_set.review {
            r.start = Some(Start::Moved);
            r.page = Page::default();
        }
        return;
    }
    let window = CommitWindow::at_end(unit);
    let captured = match &start {
        Start::Observed { head: base, .. } if base != head => Some(base.as_str()),
        _ => None,
    };
    let historical = matches!(start, Start::Missing | Start::Late | Start::Uncertain)
        && end.files.is_empty()
        && prior.is_none_or(|p| p.change_set.base_ref != end.base_ref);
    let mut found = None;
    if (historical || captured.is_some())
        && let Some(w) = window
    {
        found = commits::inspect_range(project, &w, captured).await;
        if found.is_none() && captured.is_some() {
            start = Start::Uncertain;
        }
    }
    let clean = end.files.is_empty();
    let Some(r) = &mut unit.change_set.review else { return };
    r.start = Some(start);
    if let Some((page, batch)) = found {
        // Keep HEAD→worktree statistics and the committed tree pair separate.
        if clean && !page.items.is_empty() {
            r.page = page
        }
        r.committed = Some(batch);
    }
}

/// A persisted comparison must still be bound to its own end, opening
/// boundary and source proofs. Never use workspace paths as commit evidence.
pub(crate) fn committed_batch(unit: &WorkUnit) -> Option<&Batch> {
    let window = CommitWindow::at_end(unit)?;
    let review = unit.change_set.complete_review()?;
    let batch = review.committed.as_ref()?;
    let range = batch.range.as_ref()?;
    let base = batch.base.as_deref()?;
    if !commits::oid(base)
        || base == window.head
        || range.head != window.head
        || !(1..=8).contains(&range.count)
        || !(window.start..=window.end).contains(&range.at)
    {
        return None;
    }
    match &review.start {
        Some(Start::Observed { head, .. }) if head == base => Some(batch),
        Some(Start::Missing | Start::Late | Start::Uncertain) if unit.change_set.files.is_empty() => Some(batch),
        _ => None,
    }
}
