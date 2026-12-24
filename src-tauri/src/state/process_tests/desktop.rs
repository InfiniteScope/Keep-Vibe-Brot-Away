//! No webviews, autostart, real checkout, provider or personal profile.
//! Each child owns its Tauri runtime, and both servers bind to loopback.
use super::*;
use crate::events::{ExecutionEvidence, SCHEMA};
use axum::{Json, Router, extract::State, routing::post};

pub(super) fn open(dir: &Path) -> (tauri::App<tauri::Wry>, Arc<AppState>) {
    try_open(dir).unwrap()
}

pub(super) fn try_open(dir: &Path) -> anyhow::Result<(tauri::App<tauri::Wry>, Arc<AppState>)> {
    let mut context = tauri::generate_context!();
    context.config_mut().app.windows.clear();
    let app = tauri::Builder::default().any_thread().build(context).unwrap();
    assert!(app.webview_windows().is_empty());
    let state = AppState::init_in(app.handle(), dir.into())?;
    app.manage(state.clone());
    Ok((app, state))
}

#[derive(Clone)]
struct Provider {
    calls: PathBuf,
    fill_last_slot: Option<Arc<AppState>>,
}

async fn reply(State(provider): State<Provider>, Json(request): Json<Value>) -> String {
    assert_eq!(request["model"], "local-fixture");
    let mut file = fs::OpenOptions::new().append(true).create(true).open(provider.calls).unwrap();
    file.write_all(b"x").unwrap();
    file.sync_all().unwrap();
    // Reaching the provider proves admission already succeeded. Commit the
    // competing card before returning even the first byte of the response.
    if let Some(state) = provider.fill_last_slot {
        let mut core = state.core.lock();
        assert_eq!(core.pending().count(), MAX_PENDING - 1);
        queue::test_insert(&mut core, &state.data_dir, incoming("competing")).unwrap();
        assert_eq!(core.pending().count(), MAX_PENDING);
    }
    let answer = json!({"type":"review","severity":"P1","theme":"account","text":"prepared response"});
    let chunk = json!({"choices":[{"delta":{"content":answer.to_string()}}]});
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

async fn model_server(state: &Arc<AppState>, fill_last_slot: bool) -> tokio::task::JoinHandle<()> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider = Provider { calls: state.data_dir.join("model-calls"), fill_last_slot: fill_last_slot.then(|| state.clone()) };
    let router = Router::new().route("/chat/completions", post(reply)).with_state(provider);
    let mut core = state.core.lock();
    core.settings.model = "local-fixture".into();
    core.settings.provider = "openai".into();
    core.settings.base_url = Some(format!("http://{}", listener.local_addr().unwrap()));
    core.project_live(PROJECT);
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() })
}

async fn wait_for(mut condition: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(15), async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(3)).await;
        }
    })
    .await
    .unwrap();
}

pub(super) fn deliver(dir: &Path) -> String {
    let (_app, state) = open(dir);
    tauri::async_runtime::block_on(async {
        let server = model_server(&state, false).await;
        let count = state.core.lock().pending_batch.len();
        llm::budget::try_drain_batch(&state);
        wait_for(|| state.core.lock().batch.active.is_none()).await;
        server.abort();
        let left = state.core.lock().pending_batch.len();
        if count == 0 {
            "empty"
        } else if left == count {
            "waiting"
        } else {
            "delivered"
        }
        .to_owned()
    })
}

pub(super) fn immediate(dir: &Path) -> String {
    let (_app, state) = open(dir);
    tauri::async_runtime::block_on(async {
        let server = model_server(&state, true).await;
        state.core.lock().project_live(PROJECT).events.push_back(NormalizedEvent {
            schema: SCHEMA.into(),
            id: "immediate".into(),
            project_path: PROJECT.into(),
            session_id: "opening".into(),
            emitter: "claude-code-watcher".into(),
            event_type: "tool.completed".into(),
            tool_name: "read".into(),
            ts: now_ts(),
            ..Default::default()
        });
        crate::http::run(state.clone(), project_key(PROJECT)).await;
        server.abort();
        let core = state.core.lock();
        let decision = core.decision_log.back().unwrap();
        assert!(!decision.pass);
        assert_eq!(decision.level, "G1");
        assert_eq!(decision.project, PROJECT);
        assert!(decision.reason.contains("已暂存"));
        "retained".to_owned()
    })
}

pub(super) fn http(dir: &Path, retry: bool) -> String {
    let (app, state) = open(dir);
    state.core.lock().settings.paused = true;
    crate::http::start_server(app.handle());
    tauri::async_runtime::block_on(async {
        wait_for(|| state.endpoint.get().is_some()).await;
        let endpoint = state.endpoint.get().unwrap();
        let client = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(8)).build().unwrap();
        let url = format!("http://127.0.0.1:{}", endpoint.port);
        let hello = client
            .post(format!("{url}/kvba/hello"))
            .header("X-KVBA-Token", &endpoint.hello_token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(hello["token"], endpoint.event_token);
        let path = temporary_checkout();
        let log = state.ensure_project_dir(&path).unwrap().join("events.log");
        let event = NormalizedEvent {
            schema: SCHEMA.into(),
            id: "durable-event".into(),
            event_type: "tool.completed".into(),
            ts: 1_700_000_090,
            emitter: "qoder-hook".into(),
            project_path: path,
            session_id: "local-transaction".into(),
            execution: Some(ExecutionEvidence {
                id: "same-attempt".into(),
                command: "npm test".into(),
                result_source: "adapter".into(),
                exit_code: Some(1),
                ..Default::default()
            }),
            ..Default::default()
        };
        let post = || client.post(format!("{url}/kvba/events")).header("X-KVBA-Token", &endpoint.event_token).json(&event).send();
        if !retry {
            fs::create_dir(&log).unwrap();
            let error = post().await.unwrap();
            assert_eq!(error.status(), reqwest::StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(error.text().await.unwrap(), "event store unavailable");
            assert_eq!(state.core.lock().events_ingested, 0);
            assert!(log.is_dir());
            fs::remove_dir(&log).unwrap();
            let ack = post().await.unwrap().error_for_status().unwrap().json::<Value>().await.unwrap();
            assert_eq!(ack, json!({"ok": true}));
            assert_eq!(state.core.lock().events_ingested, 1);
        }
        let bytes = fs::read(&log).unwrap();
        let duplicate = post().await.unwrap().error_for_status().unwrap().json::<Value>().await.unwrap();
        assert_eq!(duplicate, json!({"ok":true,"duplicate":true}));
        assert_eq!(fs::read(log).unwrap(), bytes);
        assert_eq!(state.core.lock().events_ingested, u64::from(!retry));
        assert_eq!(state.core.lock().projects.values().next().unwrap().events.len(), 1);
        "accepted-once".to_owned()
    })
}

pub(super) fn interrupted_ack() {
    let mut lab = Lab::new();
    assert_eq!(lab.one(Action::Http(false), None).finish(), "accepted-once");
    assert_eq!(lab.one(Action::Http(true), None).finish(), "accepted-once");
    let mut lab = Lab::new();
    lab.interrupt(Action::Http(false), "events.log", "replaced");
    assert_eq!(lab.one(Action::Http(true), None).finish(), "accepted-once");
    assert_clean(&lab.profile());
    println!("loopback unavailable=503 retry=200 duplicate=200 interrupted_ack=1 accepted_once=1");
}

pub(super) fn interrupted_handoff() {
    use crate::project_state::HandoffStep::{Confirm, Goal, Read};

    let mut lab = Lab::new();
    let root = lab.root.path().join("fixture");
    fs::create_dir(&root).unwrap();
    workunit::git::init_fixture(root.to_str().unwrap());
    fs::write(root.join("README.md"), "# Tide\n\n核对潮位观测。\n").unwrap();
    let view = |lab: &mut Lab| -> Value { serde_json::from_str(&lab.one(Action::Handoff(Read), None).finish()).unwrap() };
    let initial = view(&mut lab);
    assert_eq!(initial["version"], 1);
    assert_eq!(initial["acknowledgedVersion"], Value::Null);
    assert!(initial["decisions"].as_array().unwrap().is_empty());
    for (step, phase, version, count, ack) in [
        (Goal, "synced", 1, 0, Value::Null),
        (Goal, "replaced", 2, 1, Value::Null),
        (Confirm(2), "synced", 2, 1, Value::Null),
        (Confirm(2), "replaced", 2, 1, json!(2)),
    ] {
        let mut owner = lab.one(Action::Handoff(step), Some((store::COGNITION_FILE, phase)));
        assert!(owner.wait(Some(PAUSED)));
        assert_eq!(lab.one(Action::Restart, None).finish(), "busy");
        owner.kill_paused();
        let recovered = view(&mut lab);
        assert_eq!(recovered["version"], version);
        assert_eq!(recovered["decisions"].as_array().unwrap().len(), count);
        assert_eq!(recovered["acknowledgedVersion"], ack);
        if count == 1 {
            assert_eq!(recovered["purpose"], "逐日核对观测记录");
        }
    }
    for stale in [Goal, Confirm(1)] {
        assert_eq!(lab.one(Action::Handoff(stale), None).finish(), "stale");
    }
    let saved = view(&mut lab);
    assert_eq!(saved["version"], 2);
    assert_eq!(saved["acknowledgedVersion"], 2);
    assert_eq!(saved["decisions"].as_array().unwrap().len(), 1);
    let projects = fs::read_dir(lab.profile().join("projects")).unwrap().map(|p| p.unwrap().path()).collect_vec();
    assert_eq!(projects.len(), 1);
    assert_clean(&projects[0]);
    println!("handoff interrupted=4 concurrent_refusals=4 decisions=1 version=2 acknowledged=2 stale_refusals=2");
}
