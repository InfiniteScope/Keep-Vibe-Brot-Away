//! Opt-in Codex Desktop/CLI observer. No Codex configuration, shell hooks,
//! prompts, tool arguments, model calls or network requests are needed.
mod rollout;

use crate::events::EventStore;
use crate::state::{emit, AppState};
use rollout::{Batch, Cursor};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

pub(crate) const EMITTER: &str = "codex-local";

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Phase {
    #[default]
    Waiting,
    Active,
    Quiet,
    Ended,
    Interrupted,
    Unavailable,
}

#[derive(Clone, Default, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Activity {
    // These fields always refer to the connected repository, even when a
    // different session is currently active.
    pub phase: Phase,
    pub last_activity_at: Option<i64>,
    pub sessions: Vec<SessionStatus>,
    pub recent: Vec<SessionStatus>,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SessionStatus {
    /// Opaque in-process identity only, for deduplicating copied rollouts.
    #[serde(skip)]
    key: String,
    #[serde(skip)]
    updated_ms: i64,
    pub linked: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    pub phase: Phase,
    pub started_at: i64,
    pub last_activity_at: i64,
}

/// Explain an empty queue without inferring success from a boundary alone.
pub(crate) fn last_check(core: &crate::state::Core) -> Option<&'static str> {
    if core.codex.phase != Phase::Ended {
        return None;
    }
    let key = crate::state::project_key(core.settings.codex_project.as_ref()?);
    let project = core.projects.get(&key)?;
    let event = project.events.iter().rev().find(|e| {
        e.emitter == EMITTER
            && e.event_type == "turn.ended"
            && Some(e.ts) == core.codex.last_activity_at
    })?;
    let Some(unit) = project
        .work_units
        .iter()
        .rev()
        .find(|u| u.events.last() == Some(&event.id))
    else {
        return Some("checking");
    };
    if unit.change_set.review.is_some() && unit.change_set.collection_error.is_some() {
        return Some("gitError");
    }
    if unit.change_set.files.is_empty() {
        return Some(if unit.change_set.collection_error.is_some() {
            "gitError"
        } else {
            "clean"
        });
    }
    if let Some(review) = &unit.change_set.review {
        if review.page.items.is_empty() {
            return Some(if review.page.compared_to.is_some() {
                "unchanged"
            } else {
                "noFinding"
            });
        }
    }
    if core
        .queue
        .iter()
        .chain(&core.history)
        .any(|card| card.ref_event_id == event.id)
    {
        Some("delivered")
    } else {
        Some("filtered")
    }
}

pub(crate) fn same_root(candidate: &str, project: &str) -> bool {
    #[cfg(windows)]
    {
        let clean = |p: &str| crate::state::normalize_project_path(p.trim_start_matches(r"\\?\"));
        clean(candidate) == clean(project)
    }
    #[cfg(not(windows))]
    {
        Path::new(candidate) == Path::new(project)
    }
}

fn linked(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes()
            & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
            != 0
    }
    #[cfg(not(windows))]
    {
        meta.is_symlink()
    }
}

fn repository_root(project: &str) -> Result<String, &'static str> {
    let dir = Path::new(project);
    if !dir.is_absolute()
        || dir
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        return Err("请填写本机 Git 仓库根目录的绝对路径。");
    }
    #[cfg(windows)]
    if !matches!(dir.components().next(), Some(std::path::Component::Prefix(prefix))
        if matches!(prefix.kind(), std::path::Prefix::Disk(_)))
    {
        return Err("仅支持本机盘符下的仓库。");
    }
    if !dir
        .symlink_metadata()
        .is_ok_and(|m| m.is_dir() && !linked(&m))
    {
        return Err("仓库目录不可用，请填写真实路径。");
    }
    if !dir
        .join(".git")
        .symlink_metadata()
        .is_ok_and(|m| !linked(&m) && (m.is_dir() || m.is_file()))
    {
        return Err("未找到 .git，请选择仓库根目录。");
    }
    // Windows TEMP and clipboard paths can use a short (8.3) user name.
    let path = dir
        .canonicalize()
        .ok()
        .and_then(|p| p.into_os_string().into_string().ok())
        .ok_or("无法解析仓库目录。")?;
    #[cfg(windows)]
    let path = path.trim_start_matches(r"\\?\").to_string();
    Ok(path)
}

pub(crate) fn validate_project(project: &str) -> Result<(), &'static str> {
    if !same_root(&repository_root(project)?, project) {
        return Err("仓库实际路径已变化，请重新连接。");
    }
    Ok(())
}

#[tauri::command]
pub(crate) fn codex_set_project(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Arc<AppState>>,
    project: Option<String>,
    show_all: Option<bool>,
    show_names: Option<bool>,
) -> Result<(), &'static str> {
    if window.label() != "settings" {
        return Err("请在设置窗口中管理 Codex 接入。");
    }
    let project = project.map(|p| repository_root(p.trim())).transpose()?;
    let mut core = state.core.blocking_lock();
    let mut settings = core.settings.clone();
    settings.codex_all_sessions = project.is_some() && show_all.unwrap_or(false);
    settings.codex_show_names = settings.codex_all_sessions && show_names.unwrap_or(false);
    settings.codex_project = project;
    crate::settings::save_settings(&state.data_dir, &settings).map_err(|_| "无法保存接入设置。")?;
    core.settings = settings;
    core.codex = Activity::default();
    drop(core);
    emit(&state.app, "activity:changed", &());
    Ok(())
}

fn sessions_path() -> Option<PathBuf> {
    let home = std::env::var_os("CODEX_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|dir| dir.join(".codex")))?;
    home.is_absolute().then(|| home.join("sessions"))
}

// Resumed threads continue writing in their original date directory. Only
// discover sessions/YYYY/MM/DD/rollout-*.jsonl, never follow directory links.
fn discover(dir: &Path, depth: usize, files: &mut Vec<PathBuf>) -> io::Result<()> {
    if linked(&dir.symlink_metadata()?) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    for entry in fs::read_dir(dir)?.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if depth < 3 {
            if name.len() == if depth == 0 { 4 } else { 2 }
                && name.bytes().all(|c| c.is_ascii_digit())
                && entry.file_type().is_ok_and(|t| t.is_dir())
            {
                let _ = discover(&entry.path(), depth + 1, files);
            }
        } else if name.starts_with("rollout-")
            && name.ends_with(".jsonl")
            && entry.file_type().is_ok_and(|t| t.is_file())
        {
            files.push(entry.path());
        }
    }
    Ok(())
}

struct Observer {
    project: String,
    since: i64,
    show_all: bool,
    show_names: bool,
    files: BTreeMap<PathBuf, Cursor>,
}

impl Observer {
    fn new(project: String, since: i64) -> Self {
        Self {
            project,
            since,
            show_all: false,
            show_names: false,
            files: BTreeMap::new(),
        }
    }

    fn set_visibility(&mut self, show_all: bool, show_names: bool) {
        let show_names = show_all && show_names;
        if self.show_all != show_all || self.show_names != show_names {
            self.show_all = show_all;
            self.show_names = show_names;
            // Keep the connected turn's cursor and boundary across a settings
            // change. Re-evaluate everything else under the new visibility.
            self.files.retain(|_, cursor| cursor.is_linked());
        }
    }

    fn poll(&mut self, sessions: &Path, now: i64) -> Batch<'_> {
        let mut batch = Batch {
            project: &self.project,
            show_all: self.show_all,
            show_names: self.show_names,
            since: self.since,
            now,
            activity: Activity::default(),
            events: Vec::new(),
        };
        let mut discovered = Vec::new();
        if validate_project(&self.project).is_err()
            || discover(sessions, 0, &mut discovered).is_err()
        {
            batch.activity.phase = Phase::Unavailable;
            return batch;
        }
        // Retain cursors only for paths still reached via real directories.
        // An archived session or a directory replaced by a link disappears.
        self.files = discovered
            .into_iter()
            .map(|path| {
                let cursor = self.files.remove(&path).unwrap_or(Cursor::New);
                (path, cursor)
            })
            .collect();
        self.files.retain(|path, cursor| {
            if matches!(cursor, Cursor::Other) {
                return true;
            }
            let Ok(meta) = path.symlink_metadata() else {
                return false;
            };
            if !meta.is_file() || linked(&meta) {
                return false;
            }
            if cursor.poll(path, meta.len(), &mut batch).is_err()
                && matches!(cursor, Cursor::Matched { .. })
                && batch.activity.phase == Phase::Waiting
            {
                batch.activity.phase = Phase::Unavailable;
            }
            true
        });
        batch.events.sort_by_key(|e| e.ts);
        batch.summarize();
        batch
    }
}

fn deliver(state: &Arc<AppState>, batch: Batch<'_>) {
    let changed = {
        let mut core = state.core.blocking_lock();
        if core.settings.codex_project.as_deref() != Some(batch.project) {
            return;
        }
        // A stale list must never re-expose anonymous sessions after opt-out.
        // Only linked events can be present, so a visibility toggle need not
        // discard a local completion that arrived during the poll.
        if core.settings.codex_all_sessions == batch.show_all
            && (core.settings.codex_all_sessions && core.settings.codex_show_names)
                == batch.show_names
            && core.codex != batch.activity
        {
            core.codex = batch.activity;
            true
        } else {
            false
        }
    };
    if changed {
        emit(&state.app, "activity:changed", &());
    }
    for event in batch.events {
        // Local metadata goes through the same store and completion pipeline,
        // but never through HTTP's optional model-based project discovery.
        match EventStore::ingest(state, event) {
            Ok(Some(ev)) if ev.event_type == "turn.ended" => {
                crate::workflow::schedule_boundary(state, &ev)
            }
            Err(_) => log::warn!("Codex 本地回合记录无法入库"),
            _ => {}
        }
    }
}

pub(crate) fn start(state: Arc<AppState>) {
    tauri::async_runtime::spawn(async move {
        let mut observer: Option<Observer> = None;
        loop {
            let (project, show_all, show_names) = {
                let core = state.core.blocking_lock();
                (
                    core.settings.codex_project.clone(),
                    core.settings.codex_all_sessions,
                    core.settings.codex_show_names,
                )
            };
            if let Some(project) = project {
                let state = state.clone();
                observer = tauri::async_runtime::spawn_blocking(move || {
                    let now = chrono::Utc::now().timestamp_millis();
                    let mut watcher = observer
                        .filter(|w| w.project == project)
                        .unwrap_or_else(|| Observer::new(project, now));
                    watcher.set_visibility(show_all, show_names);
                    if let Some(home) = sessions_path() {
                        deliver(&state, watcher.poll(&home, now));
                    } else {
                        deliver(
                            &state,
                            Batch {
                                project: &watcher.project,
                                show_all,
                                show_names: watcher.show_names,
                                since: watcher.since,
                                now,
                                activity: Activity {
                                    phase: Phase::Unavailable,
                                    ..Default::default()
                                },
                                events: Vec::new(),
                            },
                        );
                    }
                    watcher
                })
                .await
                .ok();
            } else {
                observer = None;
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
}

#[cfg(test)]
mod tests;
