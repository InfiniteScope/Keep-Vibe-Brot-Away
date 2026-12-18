//! Human-readable, local-only changes for the linked repository.
//! The desktop can show evidence labels. External channels only get a closed
//! category, never the label, checked-out source, test bodies or a command.
mod behavior;
mod files;
mod observations;
mod rust_tests;
mod scripts;

use super::{ChangeScope, ChangeSet, WorkUnit};
use crate::state::AppState;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Display,
    Action,
    ReadingFilter,
    Visibility,
    Rename,
    Toggle,
    Version,
    Timing,
    Stream,
    Script,
    Scenario,
    Dependency,
    Automation,
    Test,
    Interface,
}

impl Kind {
    // A raw test or function identifier alone is useful for looking up code,
    // but rarely explains why the user should stop what they are doing.
    fn automatic(self) -> bool {
        !matches!(self, Self::Test | Self::Interface)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub kind: Kind,
    pub title: String,
    pub impact: String,
    pub check: String,
    pub sources: Vec<Source>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    pub path: String,
    pub line: Option<usize>,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub compared_to: Option<i64>,
    #[serde(default)]
    pub initial: bool,
    pub items: Vec<Item>,
    pub file_count: usize,
    /// Only an explicit preview with no supported observation shows file stats.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub examples: Vec<Source>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Review {
    pub page: Page,
    // Stable evidence identities, not a snapshot of code. Include findings
    // outside the display cap so that an unchanged tree cannot drip-feed cards.
    seen: BTreeSet<String>,
}

fn compare(changes: &ChangeSet, previous: Option<&WorkUnit>, mut items: Vec<Item>) -> Review {
    let prior = previous
        .filter(|u| {
            u.change_set.scope == ChangeScope::WorktreeAtTurnEnd
                && u.change_set.collection_error.is_none()
                && u.change_set.base_ref == changes.base_ref
        })
        .and_then(|u| Some((u.end_at, &u.change_set.review.as_ref()?.seen)));
    let mut seen = BTreeSet::new();
    items.sort_by_key(|i| i.kind);
    items.retain(|item| {
        let refs: Vec<_> = item.sources.iter().map(|s| (&s.path, &s.detail)).collect();
        let data = serde_json::to_vec(&(item.kind, &item.title, refs)).unwrap_or_default();
        let id = blake3::hash(&data).to_hex()[..24].to_string();
        let fresh = !prior.is_some_and(|(_, ids)| ids.contains(&id));
        seen.insert(id) && fresh
    });
    // Prefer independent changes over a page of near-identical controls.
    let mut kinds = BTreeSet::new();
    let (mut first, rest): (Vec<_>, Vec<_>) = items.into_iter().partition(|i| kinds.insert(i.kind));
    first.extend(rest);
    first.truncate(6);
    Review {
        page: Page {
            compared_to: prior.map(|(t, _)| t),
            initial: changes.base_ref.is_none(),
            file_count: changes.files.len(),
            examples: vec![],
            items: first,
        },
        seen,
    }
}

pub(crate) async fn inspect(
    project: &str,
    changes: &ChangeSet,
    prior: Option<&WorkUnit>,
    preview: bool,
) -> Option<Review> {
    if changes.scope != ChangeScope::WorktreeAtTurnEnd {
        return None;
    }
    let mut items = if changes.files.is_empty() || changes.formatting_only {
        vec![]
    } else {
        let files = files::load(project, changes).await?;
        tauri::async_runtime::spawn_blocking(move || observations::summarize(&files))
            .await
            .ok()?
    };
    // Manual preview may offer a lookup when the change is too low-level
    // for an alert. Never displace a usable explanation with an identifier.
    if !preview || items.iter().any(|i| i.kind.automatic()) {
        items.retain(|item| item.kind.automatic());
    }
    let mut review = compare(changes, prior, items);
    if preview && review.page.items.is_empty() {
        review.page.examples = changes
            .files
            .iter()
            .filter(|f| files::displayable(&f.path) && !observations::private(&f.path))
            .take(4)
            .map(|f| Source {
                path: f.path.clone(),
                line: None,
                detail: match (f.additions, f.deletions) {
                    (0, 0) => "行数未知".into(),
                    (a, d) => format!("+{a} / −{d} 行"),
                },
            })
            .collect();
    }
    Some(review)
}

/// Explicit preview, never a queue write. No path or content from the webview.
#[tauri::command]
pub(crate) async fn review_worktree(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<Page, &'static str> {
    if window.label() != "capsule-panel" {
        return Err("请在胶囊面板查看项目变更。");
    }
    let selected = || state.core.blocking_lock().settings.codex_project.clone();
    let project = selected().ok_or("请先连接一个仓库。")?;
    let changes = super::git::collect_linked(&project).await;
    let review = inspect(&project, &changes, None, true)
        .await
        .ok_or("无法完整读取当前仓库的变更。请检查 Git 和目录权限。")?;
    if selected().as_ref() != Some(&project) {
        return Err("已切换仓库，请重新查看。");
    }
    Ok(review.page)
}

#[cfg(test)]
mod tests;
