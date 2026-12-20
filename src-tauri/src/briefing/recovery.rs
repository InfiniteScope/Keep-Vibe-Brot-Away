//! Recover pre-upgrade observations in memory, only for the linked project.
//! Never rewrite a WorkUnit, enqueue an old card, or republish another feed.
use super::*;
use review::CommitWindow;

pub(super) fn candidates<'a>(units: impl Iterator<Item = &'a WorkUnit>, key: &str) -> Vec<CommitWindow> {
    let project = format!("proj_{key}");
    // A later read-only turn can close on exactly the same HEAD. Its much
    // shorter time span must not mask the turn in which the commit appeared.
    units
        .filter(|u| u.project_id == project && model::source(&u.id, "wu_") && !u.session_id.is_empty())
        .filter_map(CommitWindow::for_unit)
        .sorted_by_key(|w| w.end)
        .unique_by(|w| w.head.clone())
        .collect_vec()
        .into_iter()
        .rev()
        .take(3)
        .collect()
}

pub(crate) fn recover(state: &Arc<AppState>) {
    let (path, windows) = {
        let core = state.core.lock();
        let Some(path) = core.settings.codex_project.clone() else { return };
        let key = project_key(&path);
        let Some(live) = core.projects.get(&key) else { return };
        let windows = candidates(live.work_units.iter(), &key)
            .into_iter()
            .filter(|w| {
                live.work_units
                    .iter()
                    .find(|u| u.id == w.id)
                    .and_then(|u| u.change_set.complete_review())
                    .is_some_and(|r| r.legacy_recovery() && r.page.committed.is_none() && r.page.items.is_empty())
            })
            .collect_vec();
        (path, windows)
    };
    return_if!(windows.is_empty());
    let Ok(project) = state.briefings.project(&project_key(&path), state.project_dir(&path)) else { return };
    let state = state.clone();
    spawn(async move {
        let selected = || state.core.lock().settings.codex_project.as_ref() == Some(&path);
        let mut recovered = BTreeMap::new();
        for window in windows {
            return_if!(!selected());
            if let Some(page) = review::committed(&path, &window).await {
                recovered.insert(window.id, page);
            }
        }
        return_if!(!selected() || recovered.is_empty());
        *project.recovered.write() = recovered;
        spawn_blocking(move || {
            let _ = project.refresh().inspect_err(|_| log::warn!("briefing target=local error=refresh"));
        });
    });
}

pub(crate) fn last_committed(state: &AppState, path: &str) -> Option<review::Page> {
    let key = project_key(path);
    let project = state.briefings.projects.read().get(&key).cloned();
    let core = state.core.lock();
    let live = core.projects.get(&key)?;
    for window in candidates(live.work_units.iter(), &key) {
        let unit = live.work_units.iter().find(|u| u.id == window.id)?;
        let saved = unit.change_set.complete_review()?;
        if !saved.legacy_recovery() && review::committed_batch(unit).is_none() {
            continue;
        }
        if window.matches(&saved.page) {
            return Some(saved.page.clone());
        }
        if saved.legacy_recovery()
            && let Some(page) = project.as_ref().and_then(|p| p.recovered.read().get(&window.id).cloned()).filter(|p| window.matches(p))
        {
            return Some(page);
        }
    }
    None
}
