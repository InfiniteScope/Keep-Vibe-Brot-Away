//! Settings-window-only IPC. An expiring confirmation binds the exact proposal
//! to a particular project's immutable preview, including its destination.
use super::*;
use chrono::Utc;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

use crate::state::AppState;

fn settings_only(window: &tauri::WebviewWindow) -> Result<()> {
    if window.label() == "settings" {
        Ok(())
    } else {
        Err("仅设置窗口可管理简报。")
    }
}

fn project(state: &AppState, key: &str) -> Result<Arc<Project>> {
    if !state.core.blocking_lock().projects.contains_key(key) {
        return Err("未找到项目。");
    }
    state
        .briefings
        .project(key, state.data_dir.join("projects").join(key))
}

async fn background<T: Send + 'static>(
    task: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tauri::async_runtime::spawn_blocking(task)
        .await
        .map_err(|_| UNAVAILABLE)?
}

#[tauri::command]
pub(crate) fn briefing_projects(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<Value> {
    settings_only(&window)?;
    let core = state.core.blocking_lock();
    let projects: BTreeMap<_, _> = core
        .projects
        .iter()
        .map(|(key, live)| {
            let name = live
                .events
                .back()
                .and_then(|event| {
                    event
                        .project_path
                        .trim_end_matches(['/', '\\'])
                        .rsplit(['/', '\\'])
                        .next()
                })
                .unwrap_or("本地项目");
            (key, name)
        })
        .collect();
    Ok(json!({"active": core.active_project, "projects": projects}))
}

impl Project {
    pub(super) fn status(&self, listening: bool) -> Result<Value> {
        let book = self.view().ok_or(INVALID)?;
        let now = Utc::now();
        let zone = book.preferences.zone();
        let today = model::day(now, zone);
        let items = book.visible().map(|item| json!({
            "id": item.brief_id, "revision":item.revision, "date":model::day(item.updated_at, zone),
            "updatedAt":item.updated_at, "pending":item.pending(), "learning":item.learning,
            "verification":item.verification, "sources":item.source_refs, "reading":item.reading(),
            "correctionOf":item.correction_of,
        })).collect::<Vec<_>>();
        let rss = book.rss.as_ref().map(|feed| json!({
            "path": format!("/feeds/{}", feed.id), "listening":listening,
            "credentials":feed.credentials.iter().map(|c| json!({"id": c.id,"issued":c.issued})).collect::<Vec<_>>(),
        }));
        let vault = book.vault.as_ref().map(|v| {
            let id = v.target.id();
            let remaining = book.visible().filter(|item| book.previous(&id, item).unwrap_or(0) < item.revision).count();
            json!({"root": v.target.root, "folder": v.target.folder, "remaining":remaining, "error": *self.export_error.lock().unwrap()})
        });
        Ok(json!({
            "key":book.key, "preferences": book.preferences, "today":today, "items":items,
            "address":rss::ADDRESS, "rss":rss, "vault":vault
        }))
    }
}

#[tauri::command]
pub(crate) async fn briefing_view(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Arc<AppState>>,
    key: String,
) -> Result<Value> {
    settings_only(&window)?;
    let project = project(&state, &key)?;
    let service = state.briefings.clone();
    background(move || {
        if project.view().is_none() {
            project.refresh()?;
            let _ = service.sync_listener();
            project.schedule_export();
        }
        let listening = service.listener.lock().unwrap().is_some();
        project.status(listening)
    })
    .await
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub(crate) enum Proposal {
    Preferences { preferences: Preferences },
    Rss,
    Vault { root: PathBuf, folder: String },
}

pub(super) struct Preview {
    token: String,
    when: Instant,
    original: Arc<Book>,
    next: Book,
    issue: bool,
}

impl Project {
    pub(super) fn preview(&self, proposal: Proposal) -> Result<Value> {
        let book = self.view().ok_or(UNAVAILABLE)?;
        let mut next = (*book).clone();
        let issue = matches!(proposal, Proposal::Rss);
        match proposal {
            Proposal::Preferences { preferences } => {
                preferences.validate()?;
                next.preferences = preferences;
            }
            Proposal::Rss => {
                next.rss.get_or_insert_with(rss::Feed::new);
            }
            Proposal::Vault { root, folder } => {
                let target = vault::Target { root, folder }.authorize()?;
                next.vault = Some(Binding {
                    target,
                    generation: uuid::Uuid::new_v4().simple().to_string(),
                });
            }
        }
        next.publish();
        let token = uuid::Uuid::new_v4().simple().to_string();
        let alias = &next.preferences.alias;
        let rss = next.rss.as_ref().map(|feed| {
            let sample = next.feed_items(feed).next();
            json!({"path":format!("{}/feeds/{}",rss::ADDRESS,feed.id), "count":feed.published.len(),
                   "sample":sample.map(|i|format!("{}\n{}",i.reading().title,i.description()))})
        });
        let vault = next.vault.as_ref().map(|v| {
            let id = v.target.id();
            let pending = next
                .visible()
                .filter(|i| next.previous(&id, i).unwrap_or(0) < i.revision)
                .collect::<Vec<_>>();
            let sample = pending.first();
            let path = sample
                .map(|i| {
                    v.target
                        .directory(&next.key, i)
                        .join(vault::filename(i, i.revision))
                })
                .unwrap_or_else(|| v.target.root.join(&v.target.folder).join(&next.key));
            json!({"path":path, "count":pending.len(),
                "sample":sample.map(|i|vault::markdown(alias,i,next.previous(&id,i)))})
        });
        let response = json!({"token":token, "alias":alias, "rss":rss, "vault":vault,
            "count":next.visible().count(), "learning":next.preferences.learning, "timezone":next.preferences.timezone});
        *self.preview.lock().unwrap() = Some(Preview {
            token,
            when: Instant::now(),
            original: book,
            next,
            issue,
        });
        Ok(response)
    }
}

#[tauri::command]
pub(crate) async fn briefing_preview(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Arc<AppState>>,
    key: String,
    proposal: Proposal,
) -> Result<Value> {
    settings_only(&window)?;
    let project = project(&state, &key)?;
    background(move || project.preview(proposal)).await
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub(crate) enum Action {
    Confirm { token: String },
    Revoke { id: String },
    DisableRss,
    DisableVault,
    Retry,
}

impl Project {
    pub(super) fn apply(&self, action: Action) -> Result<Option<String>> {
        let _lock = self.writer.lock().unwrap();
        let current = self.view().ok_or(UNAVAILABLE)?;
        let mut next = (*current).clone();
        let mut password = None;
        match action {
            Action::Confirm { token } => {
                let preview = self
                    .preview
                    .lock()
                    .unwrap()
                    .take()
                    .filter(|p| {
                        p.token == token
                            && p.when.elapsed() < Duration::from_secs(300)
                            && *p.original == *current
                    })
                    .ok_or("预览已过期或项目内容已更新，请重新预览。")?;
                next = preview.next;
                if preview.issue {
                    password = Some(next.rss.as_mut().ok_or(INVALID)?.issue(Utc::now())?);
                }
            }
            Action::Revoke { id } => {
                let feed = next.rss.as_mut().ok_or("订阅已关闭。")?;
                feed.credentials.retain(|c| c.id != id);
                if feed.credentials.is_empty() {
                    next.rss = None;
                }
            }
            Action::DisableRss => next.rss = None,
            Action::DisableVault => next.vault = None,
            Action::Retry => return Ok(None),
        }
        self.save(next)?;
        *self.simulation.lock().unwrap() = None;
        Ok(password)
    }
}

#[tauri::command]
pub(crate) async fn briefing_apply(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Arc<AppState>>,
    key: String,
    action: Action,
) -> Result<Value> {
    settings_only(&window)?;
    let project = project(&state, &key)?;
    let service = state.briefings.clone();
    background(move || {
        let password = project.apply(action)?;
        let _ = service.sync_listener();
        project.schedule_export();
        Ok(json!({"password":password}))
    })
    .await
}

#[tauri::command]
pub(crate) fn briefing_query(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Arc<AppState>>,
    key: String,
    command: Option<String>,
) -> Result<Option<String>> {
    settings_only(&window)?;
    let project = project(&state, &key)?;
    let mut simulation = project.simulation.lock().unwrap();
    let Some(command) = command else {
        *simulation = None;
        return Ok(None);
    };
    let identity = qq::Identity::desktop();
    let session =
        simulation.get_or_insert_with(|| qq::Session::confirm(&key, identity.clone()).unwrap());
    let book = project.view().ok_or(UNAVAILABLE)?;
    Ok(session.reply(&identity, &book, &command, Utc::now()))
}
