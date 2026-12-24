//! 本地 HTTP 端点(127.0.0.1 随机端口 + 随机 token 鉴权):
//!
//! - `POST /kvba/hello`:适配器用主 token 换取事件上报 token
//! - `POST /kvba/events`:事件上报(header `X-KVBA-Token: eventToken`)
//!
//! 端点信息写入 `<dataDir>/endpoint.json` 供适配器读取。

use crate::prelude::*;
use axum::http::{HeaderMap, StatusCode};
use axum::{Json, Router, extract::State, routing::post};
use std::sync::OnceLock;

type Reply = Result<Json<Value>, (StatusCode, String)>;

pub fn start_server(handle: &tauri::AppHandle) {
    let state = handle.state::<Arc<AppState>>().inner().clone();
    spawn(async move { serve(state).await.unwrap_or_else(|e| log::error!("HTTP 服务退出，{e}")) });
}

// The file and the in-process discovery command must refer to the same
// listener. Never expose credentials through a redirected profile entry.
fn publish_endpoint(root: &Path, info: &EndpointInfo, ready: &OnceLock<EndpointInfo>) -> io::Result<()> {
    use cap_fs_ext::MetadataExt;
    const FILE: &str = "endpoint.json";
    reject_if!(ready.get().is_some(), io::ErrorKind::AlreadyExists.into());
    crate::state::lease::check_directory(root)?;
    let dir = project::open(root)?;
    match dir.symlink_metadata(FILE) {
        Ok(_) => {
            let file = project::file(&dir, FILE)?;
            reject_if!(file.metadata()?.nlink() != 1, io::ErrorKind::InvalidData.into());
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    crate::state::write_json(root.join(FILE), info).map_err(io::Error::other)?;
    ready.set(info.clone()).map_err(|_| io::ErrorKind::AlreadyExists.into())
}

async fn retry_publication(mut attempt: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    for delay in [50, 150, 450] {
        match attempt() {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Err(e),
            Err(e) => log::warn!("本地端点未能发布，{delay} 毫秒后重试。{e}"),
        }
        tokio::time::sleep(Duration::from_millis(delay)).await;
    }
    attempt()
}

async fn serve(state: Arc<AppState>) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let (port, token) = (listener.local_addr()?.port(), || hex::encode(rand::random::<[u8; 24]>()));
    let info = EndpointInfo { port, hello_token: token(), event_token: token() };
    retry_publication(|| {
        let _guard = state.core.lock();
        state.lease.verify_root()?;
        publish_endpoint(&state.data_dir, &info, &state.endpoint)
    })
    .await?;
    let router = Router::new().route("/kvba/hello", post(hello_handler)).route("/kvba/events", post(events_handler)).with_state(state);
    log::info!("KVBA 本地端点 127.0.0.1:{port} 已就绪");
    axum::serve(listener, router).await
}

fn authorized(headers: &HeaderMap, expected: &str) -> Result<(), (StatusCode, String)> {
    use subtle::ConstantTimeEq;
    let valid = headers.get("X-KVBA-Token").is_some_and(|t| bool::from(t.as_bytes().ct_eq(expected.as_bytes())));
    valid.then_some(()).ok_or_else(|| (StatusCode::UNAUTHORIZED, "invalid token".into()))
}

async fn hello_handler(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Reply {
    let endpoint = state.endpoint.get().unwrap();
    authorized(&headers, &endpoint.hello_token)?;
    Ok(Json(json!({"token":endpoint.event_token})))
}

fn event_error(error: anyhow::Error) -> (StatusCode, String) {
    if error.is::<crate::events::StoreUnavailable>() {
        (StatusCode::SERVICE_UNAVAILABLE, "event store unavailable".into())
    } else {
        (StatusCode::BAD_REQUEST, format!("bad event:{error}"))
    }
}

async fn events_handler(State(state): State<Arc<AppState>>, headers: HeaderMap, Json(ev): Json<NormalizedEvent>) -> Reply {
    authorized(&headers, &state.endpoint.get().unwrap().event_token)?;
    reject_if!(ev.emitter == crate::codex::EMITTER, (StatusCode::BAD_REQUEST, "reserved local emitter".into()));
    let Some(event) = EventStore::ingest(&state, ev).map_err(event_error)? else {
        return Ok(Json(json!({"ok":true,"duplicate":true})));
    };
    crate::memory::on_event(&state, &event);
    when!(matches!(workflow::automatic_route(&event), workflow::AutomaticRoute::LegacyWatcher) =>
        spawn(run(state, false, Some(project_key(&event.project_path)))));
    Ok(Json(json!({"ok":true})))
}

records! { local pub enum PipelineOutcome { CardCreated, Full(usize), Rejected(String, String), Paused, NoProject } }

// Score the bounded event window synchronously. A decision and its reference id
// are the only data that survive past this lock, not the user's entire history.
fn prepare(core: &mut Core, force: bool, project: Option<String>) -> Result<(GateVerdict, DecisionEntry, String), PipelineOutcome> {
    let started = std::time::Instant::now();
    reject_if!(core.settings.paused, PipelineOutcome::Paused);
    let queue_len = core.pending().count();
    // Explicit requests and background gates consult the same queue snapshot.
    reject_if!(project.is_none() && queue_len >= queue::MAX_PENDING, PipelineOutcome::Full(queue_len));
    let key = project.as_ref().or(core.active_project.as_ref()).ok_or(PipelineOutcome::NoProject)?;
    let live = core.projects.get_mut(key).ok_or(PipelineOutcome::NoProject)?;
    let last = live.events.back().ok_or(PipelineOutcome::NoProject)?;
    let session = &last.session_id;
    let opener = !force && !session.is_empty() && live.opener_session.as_ref() != Some(session);
    when!(opener => live.opener_session = Some(session.clone()));
    let now = now_ts();
    let (events, facts) = (live.events.iter().filter(|e| now - e.ts < gate::ACTIVITY_WINDOW_SECS).collect(), live.facts.as_ref());
    let (last_card_at, cooldowns, pending_cards, history) = (core.last_card_at, &core.cooldowns, core.queue.make_contiguous(), &core.history);
    let ctx = gate::GateContext { events, now, queue_len, force, opener, last_card_at, cooldowns, facts, pending_cards, history };
    let (verdict, scoring) = gate::evaluate(&ctx);
    let (ts, score, project) = (now, Some(scoring.score), last.project_path.clone());
    let elapsed_ms = started.elapsed().as_millis() as u64;
    Ok((verdict, DecisionEntry { ts, score, project, elapsed_ms, ..Default::default() }, last.id.clone()))
}

pub(crate) async fn run(state: Arc<AppState>, force: bool, project: Option<String>) -> PipelineOutcome {
    let (verdict, mut entry, ref_event_id) = match prepare(&mut state.core.lock(), force, project) {
        Ok(v) => v,
        Err(o) => return o,
    };
    let pass = match verdict {
        GateVerdict::Pass(pass) => pass,
        GateVerdict::Reject(level, why) => return entry.finish(&state, level.as_str(), &why, Some(&why)),
    };
    entry.branch = Some(format!("{:?}", pass.branch));
    let item = BatchItem { pass, project_path: entry.project.clone(), ref_event_id, created_at: now_ts() };
    use queue::InsertOutcome::*;
    match item.deliver(&state, false).await {
        Ok((Inserted, model)) => {
            let source = if model { "LLM 出稿" } else { "模板兜底,LLM 未出稿" };
            entry.finish(&state, "G7", &format!("卡片生成并入队({source})"), None)
        }
        Ok((QueueFull, _)) => {
            let message = "队列已满，已暂存生成的卡片。腾出位置后会自动补发。";
            entry.finish(&state, "G1", message, Some(message))
        }
        Ok((Duplicate, _)) => entry.finish(&state, "G6", "入队被拒，近期已有相同正文", Some("队列中或近 20 分钟内已有相同内容。")),
        Ok((StorageFailed, _)) => entry.finish(&state, "G7", "卡片未能保存，未入队", Some("请检查本机数据目录和写入权限。")),
        Err(e) if e == llm::budget::BUDGET_EXCEEDED_PREFIX => {
            entry.finish(&state, "G7", "预算已用完，已暂存，额度恢复后补发", Some("已暂存，今日预算已用完"))
        }
        Err(e) if llm::budget::storage_error(&e).is_some() => entry.finish(&state, "G7", &e, Some(&e)),
        Err(e) => {
            let detail = truncate_chars(&e, 180);
            let end = if detail.len() < e.len() { "…" } else { "" };
            entry.finish(&state, "G7", &format!("LLM 分析失败，{detail}{end}"), Some(&e))
        }
    }
}

impl DecisionEntry {
    fn finish(mut self, state: &AppState, level: &str, reason: &str, error: Option<&str>) -> PipelineOutcome {
        self.level = level.into();
        self.pass = error.is_none();
        self.reason = reason.into();
        self.ts = now_ts();
        {
            let mut core = state.core.lock();
            let log = &mut core.decision_log;
            push_recent(log, self.clone(), gate::DECISION_LOG_KEEP);
            // Append a single decision and compact only beyond the disk high-water mark.
            state
                .lease
                .verify_root()
                .map_err(anyhow::Error::from)
                .and_then(|_| crate::state::append_log(&state.data_dir.join("decision-log.jsonl"), log, gate::DECISION_LOG_TRIM_AT))
                .unwrap_or_else(|e| log::warn!("无法保存决策日志，{e}"));
        }
        emit(&state.app, "decision:new", &self);
        error.map_or(PipelineOutcome::CardCreated, |why| PipelineOutcome::Rejected(self.level, why.into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;

    fn fixture_endpoint() -> EndpointInfo {
        EndpointInfo { port: 12345, hello_token: "example".into(), event_token: "sample".into() }
    }

    #[tokio::test]
    async fn discovery_retries_transient_failure_and_only_publishes_one_listener() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("endpoint.json");
        fs::create_dir(&path).unwrap();
        let ready = OnceLock::new();
        let info = fixture_endpoint();
        let mut attempts = 0;
        retry_publication(|| {
            assert!(ready.get().is_none());
            attempts += 1;
            if attempts == 2 {
                fs::rename(&path, dir.path().join("aside"))?;
                fs::write(&path, b"stale process")?;
            }
            publish_endpoint(dir.path(), &info, &ready)
        })
        .await
        .unwrap();
        assert_eq!(attempts, 2);
        assert_eq!(ready.get().unwrap().port, info.port);
        let other = EndpointInfo { port: info.port + 1, ..fixture_endpoint() };
        assert!(publish_endpoint(dir.path(), &other, &ready).is_err());
        assert_eq!(fs::read(path).unwrap(), serde_json::to_vec(&info).unwrap());
    }

    #[tokio::test]
    async fn discovery_never_announces_or_replaces_a_linked_endpoint() {
        let dir = tempfile::tempdir().unwrap();
        let external = tempfile::tempdir().unwrap();
        let target = external.path().join("unrelated.txt");
        let path = dir.path().join("endpoint.json");
        fs::write(&target, b"unchanged").unwrap();
        fs::hard_link(&target, &path).unwrap();
        let ready = OnceLock::new();
        let info = fixture_endpoint();
        let mut attempts = 0;
        let result = retry_publication(|| {
            attempts += 1;
            publish_endpoint(dir.path(), &info, &ready)
        })
        .await;
        assert!(result.is_err() && ready.get().is_none());
        assert_eq!(attempts, 4);
        assert_eq!(fs::read(&path).unwrap(), b"unchanged");
        fs::rename(&path, dir.path().join("aside")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &path).unwrap();
        #[cfg(windows)]
        if std::os::windows::fs::symlink_file(&target, &path).is_err() {
            return;
        }
        assert!(publish_endpoint(dir.path(), &info, &ready).is_err());
        assert!(ready.get().is_none() && fs::symlink_metadata(&path).unwrap().is_symlink());
        assert_eq!(fs::read(&target).unwrap(), b"unchanged");
    }

    #[test]
    fn storage_failure_is_retryable_and_never_an_ack_or_a_wire_validation_error() {
        let error = anyhow::Error::new(crate::events::StoreUnavailable).context("local-only path");
        assert_eq!(event_error(error), (StatusCode::SERVICE_UNAVAILABLE, "event store unavailable".into()));
        assert_eq!(event_error(anyhow::anyhow!("invalid schema")).0, StatusCode::BAD_REQUEST);
    }

    #[test]
    fn scheduled_watcher_keeps_its_project_and_other_openers_are_untouched() {
        let mut core = Core::empty(Settings::default());
        for name in ["one", "two"] {
            let e = NormalizedEvent {
                id: format!("id-{name}"),
                project_path: name.into(),
                ts: now_ts(),
                session_id: format!("session-{name}"),
                event_type: "turn.ended".into(),
                ..Default::default()
            };
            core.project_live(name).events.push_back(e);
        }
        let one = project_key("one");
        let two = project_key("two");
        core.active_project = Some(two.clone());
        let (_, entry, id) = prepare(&mut core, false, Some(one.clone())).unwrap();
        assert_eq!((entry.project.as_str(), id.as_str()), ("one", "id-one"));
        assert_eq!(core.projects[&one].opener_session.as_deref(), Some("session-one"));
        assert_eq!(core.projects[&two].opener_session, None);
        let (_, entry, id) = prepare(&mut core, true, None).unwrap();
        assert_eq!((entry.project.as_str(), id.as_str()), ("two", "id-two"));
        assert_eq!(core.projects[&two].opener_session, None);
        assert!(matches!(prepare(&mut core, false, Some("absent".into())), Err(PipelineOutcome::NoProject)));
        core.queue.extend((0..queue::MAX_PENDING).map(|i| queue::Card { id: i.to_string(), status: "pending".into(), ..Default::default() }));
        assert!(matches!(prepare(&mut core, true, None), Err(PipelineOutcome::Full(queue::MAX_PENDING))));
        let (verdict, _, _) = prepare(&mut core, false, Some(one.clone())).unwrap();
        assert!(matches!(verdict, GateVerdict::Reject(gate::GateLevel::G1, _)));
        core.settings.paused = true;
        assert!(matches!(prepare(&mut core, true, None), Err(PipelineOutcome::Paused)));
    }
    #[test]
    fn tokens_cannot_substitute_for_each_other() {
        let mut map = HeaderMap::new();
        assert!(authorized(&map, "first").is_err());
        map.insert("X-KVBA-Token", "first".parse().unwrap());
        assert!(authorized(&map, "first").is_ok());
        assert!(authorized(&map, "second").is_err());
    }
}
