//! Exercise the real desktop preview and streaming contract with a private
//! temporary profile. No keyring, agent watcher or external provider.
use super::*;
use axum::{Json, Router, extract::State, routing::post};
use desktop::Request;

type Captures = Arc<Mutex<Vec<Value>>>;

async fn reply(State(seen): State<Captures>, Json(body): Json<Value>) -> String {
    let mut seen = seen.lock();
    seen.push(body);
    let mut answer = json!({
        "current":{"text":"汇总当天的雨量。","refs":[1]},
        "verify":{"text":"查看汇总是否包含当天的观测。","refs":[1]}
    });
    match seen.len() {
        1 => (),
        // An invented source must fail decoding and trigger the strict retry.
        2 => answer["current"]["origin"] = json!("forged.md:1"),
        _ => answer["verify"]["refs"] = json!([999]),
    }
    let chunk = json!({"choices":[{"delta":{"content":answer.to_string()}}]});
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

#[test]
#[ignore = "Windows Tauri integration: run in its own process with loopback allowed"]
fn windows_preview_round_trip() {
    let profile = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let root = repo.path().canonicalize().unwrap();
    let path = root.to_str().unwrap().trim_start_matches(r"\\?\");
    fs::write(root.join("README.md"), "# Rainfall\n\n将降雨观测汇总为每日清单。\n").unwrap();
    fs::create_dir(root.join("docs")).unwrap();
    fs::write(root.join("docs/guide.md"), "# 观测台\n\n海边站点采用独立的雨量计。\n").unwrap();
    let mut context = tauri::generate_context!();
    context.config_mut().app.windows.clear();
    let app = tauri::Builder::default().any_thread().build(context).unwrap();
    let state = AppState::init_in(app.handle(), profile.path().to_owned()).unwrap();
    tauri::async_runtime::block_on(async {
        assert!(workunit::git::git_command(path, &["init", "--quiet", "--template="]).status().await.unwrap().success());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let config = ("openai".to_string(), "local-mock".to_string(), Some(base), "fake-key".to_string());
        {
            let mut core = state.core.lock();
            core.settings.codex_project = Some(path.into());
            (core.settings.provider, core.settings.model, core.settings.base_url) = (config.0.clone(), config.1.clone(), config.2.clone());
        }
        let key = project_key(path);
        let access = |req| desktop::access(&state, "settings", key.clone(), Period::Checkpoint, req);
        let mut page = access(Request::Read).await.unwrap();
        for (kind, text) in [(decisions::Kind::Goal, "private-goal"), (decisions::Kind::Decision, "private-choice")] {
            let entry = decisions::Entry {
                kind,
                text: text.into(),
                reason: "private-reason".into(),
                cost: "private-cost".into(),
                capability_id: None,
                subject: None,
                supersedes: None,
            };
            page = access(Request::Record(page["version"].as_u64().unwrap(), entry)).await.unwrap();
        }
        assert_eq!(page["purpose"], "private-goal");
        assert!(page["decisions"].to_string().contains("private-choice"));
        let version = page["version"].as_u64().unwrap();
        let preview = input_for(&state, "settings", &key, version, false).await.unwrap();
        let extended = input_for(&state, "settings", &key, version, true).await.unwrap();
        assert!(extended.input.contains("海边站点"));
        assert!(preview.input.contains("降雨观测"));
        assert_ne!(preview.token, extended.token);

        let captured = Captures::default();
        let router = Router::new().route("/chat/completions", post(reply)).with_state(captured.clone());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let result = request(config.clone(), &preview).await.unwrap();
        assert_eq!(result["sections"][0]["refs"][0]["origin"], "README.md:3");
        assert_eq!(request(config, &preview).await, Err(INVALID));
        server.abort();
        let captured = captured.lock();
        assert_eq!(captured.len(), 3);
        for (n, body) in captured.iter().enumerate() {
            let messages = &body["messages"];
            assert_eq!(messages[0]["content"], SYSTEM);
            let sent = messages[1]["content"].as_str().unwrap();
            if n < 2 {
                assert_eq!(sent, preview.input);
            } else {
                assert!(sent.starts_with(&preview.input));
            }
            assert!(!contains_any(&body.to_string(), &["private-", "海边站点", "README.md", "forged.md", "fake-key", &preview.token, &key]));
        }
    });
}
