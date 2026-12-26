//! The settings webview may address a known project by key. No frontend path
//! is ever opened. Reading a projection cannot move a user's checkpoint.
use super::*;
use decisions::Entry;
use handoff::Period;
use store::CognitionSnapshot;
use timeline::Checkpoint;

type Response = Result<Value, &'static str>;
const STALE: &str = "项目已变化，请刷新当前版本，核对新的依据后再保存。";

pub(super) enum Request {
    Read,
    Acknowledge(u64),
    Record(u64, Entry),
}

fn linked(core: &Core, key: &str) -> Option<String> {
    core.settings.codex_project.as_ref().filter(|s| project_key(s) == key).cloned()
}

impl CognitionSnapshot {
    pub(super) fn acknowledge(&mut self, displayed: &VecDeque<Checkpoint>, version: u64, at: i64) -> Result<(), &'static str> {
        let t = &mut self.project.timeline;
        let point = displayed.iter().rev().find(|p| p.version == version).ok_or("该版本的阅读记录已过期，请刷新后再标记已读。")?;
        reject_if!(
            version > self.project.revision || t.acknowledged.as_ref().is_some_and(|p| p.version > version) || point.segment != t.segment,
            STALE
        );
        if t.acknowledged.as_ref().is_none_or(|p| p.version != version) {
            t.acknowledged = Some(point.clone());
            t.acknowledged_at = Some(at);
        }
        Ok(())
    }

    pub(super) fn apply_request(&mut self, request: Request, displayed: &VecDeque<Checkpoint>, at: i64) -> Result<(), &'static str> {
        match request {
            Request::Read => Ok(()),
            Request::Acknowledge(v) => self.acknowledge(displayed, v, at),
            Request::Record(v, entry) => {
                reject_if!(v != self.project.revision || !displayed.iter().any(|p| p.version == v), STALE);
                self.decide(entry, at)
            }
        }
    }
}

pub(super) async fn access(state: &Arc<AppState>, label: &str, key: String, period: Period, request: Request) -> Response {
    reject_if!(label != "settings", "请在设置窗口中查看项目接手记录。");
    reject_if!(!checks::marker(&key, "", 16), "无效的项目标识。");
    let (path, connection) = {
        let core = state.core.lock();
        let path = linked(&core, &key);
        reject_if!(path.is_none() && !core.projects.contains_key(&key), "未找到项目。");
        reject_if!(
            path.is_none() && matches!(&request, Request::Record(_, e) if e.kind == decisions::Kind::Link),
            "请先连接此项目，再关联检查。"
        );
        (path, core.connection)
    };
    let _writer = storage::writer(state, &key).await;
    let selected = |core: &Core| linked(core, &key) == path && (path.is_none() || core.connection == connection);
    let still_selected = || selected(&state.core.lock());
    reject_if!(!still_selected(), STALE);
    let blocked = state.cognition_blocked.contains(&key);
    let (mut snapshot, unsaved, displayed) = {
        let core = state.core.lock();
        let live = core.projects.get(&key).ok_or("项目不可用。")?;
        (live.snapshot(&key), live.unsaved, live.displayed.clone())
    };
    let (changed, history) = match &path {
        Some(p) if !blocked => {
            let (changed, pending) = tokio::join!(snapshot.update_inventory(p, false), history::Pending::read(p));
            (changed, Some(pending))
        }
        _ => (false, None),
    };
    let now = now_ts();
    if changed {
        snapshot.changed(now);
    }
    let sampled = !changed && !blocked && path.is_some() && matches!(request, Request::Read) && snapshot.sample_read(now);
    reject_if!(!still_selected(), STALE);
    let mut saved = !blocked && !unsaved;
    if (changed || sampled || unsaved) && !blocked {
        saved = storage::write(state, snapshot.clone(), true).await?;
        if saved && unsaved {
            state.briefings.schedule(&key, state.data_dir.join("projects").join(&key), std::iter::empty());
        }
    }
    if !matches!(request, Request::Read) {
        reject_if!(!saved, "当前快照未保存，暂不能标记已读或记录决策。");
        snapshot.apply_request(request, &displayed, now)?;
        reject_if!(!still_selected(), STALE);
        // A second write after a refresh must carry a different storage id.
        snapshot.snapshot_id = uuid::Uuid::new_v4().to_string();
        snapshot.saved_at = Utc::now().timestamp_millis();
        storage::write(state, snapshot.clone(), false).await?;
    }
    let is_linked = path.is_some();
    let (mut view, point) = spawn_blocking(move || snapshot.project_view(period, is_linked, saved, now))
        .await
        .map_err(|_| "生成接手页时遇到错误，请刷新后重试。")?;
    orientation::attach(&mut view, history).await;
    let mut core = state.core.lock();
    reject_if!(!selected(&core), STALE);
    if saved {
        let shown = &mut core.projects.get_mut(&key).ok_or("项目不可用。")?.displayed;
        shown.retain(|p| p.version != point.version);
        push_recent(shown, point, 8);
    }
    Ok(view)
}

#[tauri::command]
pub(crate) async fn project_handoff(window: tauri::WebviewWindow, state: App<'_>, project_key: String, period: Period) -> Response {
    access(&state, window.label(), project_key, period, Request::Read).await
}

#[tauri::command]
pub(crate) async fn acknowledge_handoff(
    window: tauri::WebviewWindow, state: App<'_>, project_key: String, period: Period, version: u64,
) -> Response {
    access(&state, window.label(), project_key, period, Request::Acknowledge(version)).await
}

#[tauri::command]
pub(crate) async fn record_project_decision(
    window: tauri::WebviewWindow, state: App<'_>, project_key: String, period: Period, version: u64, entry: Entry,
) -> Response {
    access(&state, window.label(), project_key, period, Request::Record(version, entry)).await
}
