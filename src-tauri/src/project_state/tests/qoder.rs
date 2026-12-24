//! Optional cross-repository check with synthetic Qoder transcripts and hook envelopes.
//! The test command, exit codes, adapter, HTTP endpoint and disk are real.
use super::*;
use crate::process::{capture, quiet};
use desktop::access;
use std::time::Duration;
use tauri::Manager;
use tokio::time::{sleep, timeout};

const SESSION: &str = "local-scope-test";

async fn send(hook: &Path, profile: &Path, repo: &str, payload: Value) {
    let mut command = quiet("node");
    command
        .arg(hook)
        .current_dir(repo)
        .env_remove("NODE_OPTIONS")
        .env("NODE_USE_ENV_PROXY", "0")
        .env("KVBA_HOOK_DRY_RUN", "0")
        .env("KVBA_HOOK_DEBUG", "0")
        .env("KVBA_ENDPOINT", profile.join("endpoint.json"))
        .env("QODER_PROJECT_DIR", repo);
    assert!(capture(command, &serde_json::to_vec(&payload).unwrap(), 4096, 10).await.unwrap().is_some());
}

async fn run_check(hook: &Path, profile: &Path, path: &str, folder: &str, index: usize, expected: i32) -> (PathBuf, i32) {
    let cwd = Path::new(path).join(folder);
    fs::create_dir_all(&cwd).unwrap();
    fs::write(
        cwd.join("check.cjs"),
        "require('node:test')('increment', () => require('node:assert/strict').equal(require('./counter.cjs')(1), 2));",
    )
    .unwrap();
    fs::write(cwd.join("counter.cjs"), if expected != 0 { "module.exports = n => n" } else { "module.exports = n => n + 1" }).unwrap();
    let args = ["--test", "--test-reporter=tap", "check.cjs"];
    let result = timeout(Duration::from_secs(10), quiet("node").env_remove("NODE_OPTIONS").current_dir(&cwd).args(args).output())
        .await
        .unwrap()
        .unwrap();
    let code = result.status.code().unwrap();
    let stdout = String::from_utf8(result.stdout).unwrap();
    assert_eq!(code, expected);
    assert!(stdout.contains(if code == 0 { "ok 1 - increment" } else { "not ok 1 - increment" }), "{stdout}");
    let call = format!("call-{index}");
    let file = profile.join("test-transcript.jsonl");
    let input = json!({"command":format!("node {}",args.join(" ")), "dir_path":cwd});
    let tool =
        json!({"type":"assistant","sessionId":SESSION, "message":{"content":[{"type":"tool_use","id":call,"name":"Bash","input":input}]}});
    let response = json!({"type":"user","sessionId":SESSION,"timestamp":Utc::now().to_rfc3339(),
        "message":{"content":[{"type":"tool_result","tool_use_id":call}]}, "toolUseResult":{"exitCode":code,"stdout":stdout}});
    fs::write(&file, format!("{tool}\n{response}\n")).unwrap();
    send(
        hook,
        profile,
        path,
        json!({"hook_event_name":"PostToolUse","cwd":path,"session_id":SESSION,
        "tool_name":"Bash","tool_input":input,"tool_use_id":call,"transcript_path":file}),
    )
    .await;
    let end = json!({"hook_event_name":"Stop","cwd":path,"session_id":SESSION,"turn_id":format!("turn-{index}")});
    send(hook, profile, path, end.clone()).await;
    send(hook, profile, path, end).await;
    (cwd, code)
}

#[test]
#[ignore = "Windows, Node and an explicit KVBA_TEST_QODER_HOOK path, isolated loopback process"]
fn windows_qoder_check_round_trip() {
    let hook = PathBuf::from(std::env::var_os("KVBA_TEST_QODER_HOOK").expect("specify the local Qoder hook"));
    assert!(hook.is_absolute() && hook.is_file());
    let dir = tempfile::tempdir().unwrap();
    let (_repo, path) = tauri::async_runtime::block_on(acceptance::checkout(&[("README.md", "# Counter\n\nCount local observations.")]));
    let key = project_key(&path);
    let mut context = tauri::generate_context!();
    context.config_mut().app.windows.clear();
    let app = tauri::Builder::default().any_thread().build(context).unwrap();
    let state = AppState::init_in(app.handle(), dir.path().to_owned()).unwrap();
    state.core.lock().settings.codex_project = Some(path.clone());
    app.manage(state.clone());
    crate::http::start_server(app.handle());
    tauri::async_runtime::block_on(async {
        let wait = || sleep(Duration::from_millis(20));
        timeout(Duration::from_secs(5), async {
            while state.endpoint.get().is_none() {
                wait().await;
            }
        })
        .await
        .unwrap();
        let mut first = None;
        let mut failure = Value::Null;
        for (index, (folder, expected)) in [("web", 1), ("desktop", 0), ("web", 0)].into_iter().enumerate() {
            let (cwd, code) = run_check(&hook, dir.path(), &path, folder, index, expected).await;
            timeout(Duration::from_secs(8), async {
                while state.core.lock().projects.get(&key).is_none_or(|p| p.work_units.len() <= index) {
                    wait().await;
                }
            })
            .await
            .expect("the hook must deliver and persist each turn");
            let view = access(&state, "settings", key.clone(), Period::Checkpoint, Request::Read).await.unwrap();
            assert_eq!(view["saved"], true);
            // The workspace diff can legitimately name new files. Execution
            // evidence must expose neither the invocation nor its output.
            let projection = view.to_string();
            assert!(!projection.contains("--test-reporter") && !projection.contains("ok 1 - increment"));
            for section in ["pending", "passed"] {
                assert!(!view[section].to_string().contains("check.cjs"));
            }
            let stored = store::restore(&state.project_dir(&path), &key).unwrap().unwrap();
            assert_eq!(stored.work_units.len(), index + 1);
            let records = &stored.work_units[index].executions;
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].result_source, "transcript");
            assert_eq!(records[0].exit_code, Some(code));
            assert_eq!(Path::new(&records[0].cwd), cwd);
            let restored = stored.handoff(Period::Checkpoint, true, true, now_ts());
            assert_eq!(view["pending"], restored["pending"]);
            assert_eq!(view["passed"], restored["passed"]);
            assert_eq!(view["passed"].as_array().unwrap().len(), index);
            if index == 0 {
                assert_eq!(view["pending"].as_array().unwrap().len(), 1);
                failure = view["pending"][0]["id"].clone();
                first = view["version"].as_u64();
                access(&state, "settings", key.clone(), Period::Checkpoint, Request::Acknowledge(first.unwrap())).await.unwrap();
            } else {
                assert_eq!(view["acknowledgedVersion"], json!(first));
                if index == 1 {
                    assert_eq!(view["pending"].as_array().unwrap().len(), 1);
                    assert_eq!(view["pending"][0]["id"], failure);
                    assert!(view["pending"][0]["evidence"].to_string().contains("/web"));
                    assert!(view["passed"][0]["detail"].as_str().unwrap().contains("/desktop"));
                    assert!(!view["changes"].as_array().unwrap().iter().any(|row| row["kind"] == "resolved"));
                } else {
                    assert_eq!(view["pending"], json!([]));
                    assert!(view["changes"].as_array().unwrap().iter().any(|row| row["kind"] == "resolved"));
                }
            }
            println!("turn {}: {folder} exit={code}, pending={}, passes={index}", index + 1, view["pending"].as_array().unwrap().len());
        }
    });
}
