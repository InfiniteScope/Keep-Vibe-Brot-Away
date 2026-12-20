//! Opt-in Codex Desktop/CLI observer. No Codex configuration, shell hooks,
//! prompts, tool arguments, model calls or network requests are needed.
use crate::prelude::*;
use kvba_codex_local::Phase;
pub(crate) use kvba_codex_local::{Activity, EMITTER, same_root};

/// An in-flight observation of A cannot be applied after A → B → A,
/// even if the user changes projects within a single polling interval.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) struct Connection {
    generation: u64,
    pub since_ms: i64,
}

fn apply_settings(core: &mut Core, settings: Settings) {
    if core.settings.codex_project != settings.codex_project {
        if let Some(old) = core.settings.codex_project.as_ref().and_then(|path| core.projects.get_mut(&project_key(path))) {
            old.openings.clear();
        }
        core.connection = Connection { generation: core.connection.generation.wrapping_add(1), since_ms: Utc::now().timestamp_millis() };
    }
    core.settings = settings;
    core.codex = Activity::default();
}

/// Explain an empty queue without inferring success from a boundary alone.
pub(crate) fn last_check(core: &Core) -> Option<&'static str> {
    (core.codex.phase == Phase::Ended).then_some(())?;
    let (p, at) = (core.projects.get(&project_key(core.settings.codex_project.as_ref()?))?, core.codex.last_activity_at?);
    let event = p.events.iter().rfind(|e| e.emitter == EMITTER && e.event_type == "turn.ended" && e.ts == at)?;
    let Some(unit) = p.work_units.iter().rfind(|u| u.events.last() == Some(&event.id)) else { return Some("checking") };
    let changes = &unit.change_set;
    let empty = changes.files.is_empty();
    Some(match &changes.review {
        _ if (empty || changes.review.is_some()) && changes.collection_error.is_some() => "gitError",
        _ if empty && !changes.review.as_ref().is_some_and(|r| r.page.committed.is_some()) => "clean",
        Some(r) if r.page.items.is_empty() && r.page.compared_to.is_some() => "unchanged",
        Some(r) if r.page.items.is_empty() => "noFinding",
        _ if core.queue.iter().chain(&core.history).any(|c| c.ref_event_id == event.id) => "delivered",
        _ => "filtered",
    })
}

fn linked(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        meta.is_symlink()
    }
}

fn repository_root(project: &str) -> Result<String, &'static str> {
    use std::path::Component as Part;
    let dir = Path::new(project);
    reject_if!(!dir.is_absolute() || dir.components().contains(&Part::ParentDir), "请填写本机 Git 仓库根目录的绝对路径。");
    #[cfg(windows)]
    {
        let disk = matches!(dir.components().next(), Some(Part::Prefix(p)) if matches!(p.kind(), std::path::Prefix::Disk(_)));
        reject_if!(!disk, "仅支持本机盘符下的仓库。");
    }
    reject_if!(!dir.symlink_metadata().is_ok_and(|m| m.is_dir() && !linked(&m)), "仓库目录不可用，请填写真实路径。");
    let git = dir.join(".git").symlink_metadata().is_ok_and(|m| !linked(&m) && (m.is_dir() || m.is_file()));
    reject_if!(!git, "未找到 .git，请选择仓库根目录。");
    // Windows TEMP and clipboard paths can use a short (8.3) user name.
    let path = dir.canonicalize().ok().and_then(|p| p.into_os_string().into_string().ok()).ok_or("无法解析仓库目录。")?;
    // A canonical Unix path starts with '/' and never has a Win32 verbatim prefix.
    Ok(path.trim_start_matches(r"\\?\").to_owned())
}

pub(crate) fn validate_project(project: &str) -> Result<(), &'static str> {
    reject_if!(!same_root(&repository_root(project)?, project), "仓库实际路径已变化，请重新连接。");
    Ok(())
}

#[tauri::command]
pub(crate) fn codex_set_project(
    window: tauri::WebviewWindow, state: App<'_>, project: Option<String>, show_all: Option<bool>, show_names: Option<bool>,
) -> Result<(), &'static str> {
    reject_if!(window.label() != "settings", "请在设置窗口中管理 Codex 接入。");
    let project = project.map(|p| repository_root(p.trim())).transpose()?;
    let mut core = state.core.lock();
    let mut settings = core.settings.clone();
    settings.codex_all_sessions = project.is_some() && show_all.unwrap_or(false);
    settings.codex_show_names = settings.codex_all_sessions && show_names.unwrap_or(false);
    settings.codex_project = project;
    crate::settings::save_settings(&state.data_dir, &settings).map_err(|_| "无法保存接入设置。")?;
    apply_settings(&mut core, settings);
    drop(core);
    crate::briefing::recover(&state);
    emit(&state.app, "activity:changed", &());
    Ok(())
}

fn sessions_path() -> Option<PathBuf> {
    let custom = std::env::var_os("CODEX_HOME").filter(|s| !s.is_empty());
    let home = custom.map(PathBuf::from).or_else(|| std::env::home_dir().map(|dir| dir.join(".codex")))?;
    home.is_absolute().then(|| home.join("sessions"))
}

// The desktop owns the grant and poll lifecycle. The adapter sees only a
// validated project, a sessions directory, the two visibility flags and a clock.
struct Observer {
    project: String,
    connection: Connection,
    show_all: bool,
    show_names: bool,
    source: kvba_codex_local::Observer,
}

#[derive(Default)]
struct Batch<'a> {
    project: &'a str,
    connection: Connection,
    show_all: bool,
    show_names: bool,
    complete: bool,
    activity: Activity,
    events: Vec<NormalizedEvent>,
}

impl From<kvba_codex_local::Event> for NormalizedEvent {
    fn from(event: kvba_codex_local::Event) -> Self {
        let kvba_codex_local::Event { schema, id, emitter, event_type, ts, project_path, session_id, excerpt } = event;
        Self {
            schema,
            id,
            emitter,
            event_type,
            ts,
            project_path,
            session_id,
            excerpt: crate::events::Excerpt { active_since: excerpt.active_since, ..Default::default() },
            ..Default::default()
        }
    }
}

impl Observer {
    fn new(project: String, since: i64) -> Self {
        let source = kvba_codex_local::Observer::new(project.clone(), since);
        Self { project, connection: Connection::default(), show_all: false, show_names: false, source }
    }

    fn resume(last: Option<Self>, project: String, connection: Connection, now: i64) -> Self {
        last.filter(|w| w.project == project && w.connection == connection).unwrap_or_else(|| {
            // Include work finished between explicit opt-in and the first poll.
            // On application restart the new grant begins at this poll.
            let since = if connection.since_ms > 0 { connection.since_ms.min(now) } else { now };
            Self { connection, ..Self::new(project, since) }
        })
    }

    fn set_visibility(&mut self, all: bool, names: bool) {
        (self.show_all, self.show_names) = (all, all && names);
        self.source.set_visibility(self.show_all, self.show_names);
    }

    fn poll(&mut self, sessions: &Path, now: i64) -> Batch<'_> {
        let mut batch = Batch {
            project: &self.project,
            connection: self.connection,
            show_all: self.show_all,
            show_names: self.show_names,
            ..Default::default()
        };
        if validate_project(&self.project).is_err() {
            batch.activity.phase = Phase::Unavailable;
            return batch;
        }
        let result = self.source.poll(sessions, now);
        batch.activity = result.activity;
        batch.complete = result.complete;
        batch.events = result.events.into_iter().map(Into::into).collect();
        batch
    }
}

fn deliver(state: &Arc<AppState>, batch: Batch<'_>) {
    let mut core = state.core.lock();
    return_if!(core.connection != batch.connection || core.settings.codex_project.as_deref() != Some(batch.project));
    // An archived rollout or a change of turn_context may have no final
    // event. Keep real endings until ingestion has consumed their openers.
    if batch.complete
        && let Some(live) = core.projects.get_mut(&project_key(batch.project))
    {
        live.openings.retain(|session, _| {
            batch.activity.sessions.iter().any(|s| s.linked && s.key == *session && matches!(s.phase, Phase::Active | Phase::Quiet))
                || batch.events.iter().any(|e| e.session_id == *session && matches!(e.event_type.as_str(), "turn.ended" | "turn.aborted"))
        });
    }
    // A stale list must never re-expose anonymous sessions after opt-out.
    // Only linked events can be present, so a visibility toggle need not
    // discard a local completion that arrived during the poll.
    let all = core.settings.codex_all_sessions;
    let changed = (all, all && core.settings.codex_show_names) == (batch.show_all, batch.show_names) && core.codex != batch.activity;
    if changed {
        // A long turn can remain active without emitting tool events. Only
        // timestamps of the attached repository affect its quiet window.
        let key = project_key(batch.project);
        for s in batch.activity.sessions.iter().filter(|s| s.linked && matches!(s.phase, Phase::Active | Phase::Quiet)) {
            state.briefings.activity(&key, &s.key, s.active_since, s.last_activity_at);
        }
        core.codex = batch.activity;
    }
    drop(core);
    when!(changed => emit(&state.app, "activity:changed", &()));
    for event in batch.events {
        // Local metadata goes through the same store and completion pipeline,
        // but never through HTTP's optional model-based project discovery.
        let _ = EventStore::ingest_if_current(state, event, Some(batch.connection)).inspect_err(|_| log::warn!("Codex 本地回合记录无法入库"));
    }
}

fn tick(state: &Arc<AppState>, last: Option<Observer>) -> Option<Observer> {
    let (project, all, names, connection) = {
        let core = state.core.lock();
        let s = &core.settings;
        (s.codex_project.clone()?, s.codex_all_sessions, s.codex_show_names, core.connection)
    };
    let now = Utc::now().timestamp_millis();
    let mut watcher = Observer::resume(last, project, connection, now);
    watcher.set_visibility(all, names);
    deliver(state, watcher.poll(&sessions_path().unwrap_or_default(), now));
    Some(watcher)
}

pub(crate) fn start(state: Arc<AppState>) {
    spawn(async move {
        let mut observer = None;
        loop {
            let state = state.clone();
            observer = spawn_blocking(move || tick(&state, observer)).await.ok().flatten();
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
}

#[cfg(test)]
mod tests;
