//! Dedicated Tauri process, no windows, network clients or real data directory.
use super::*;
use desktop::access;

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) enum HandoffStep {
    Read,
    Goal,
    Confirm(u64),
}

impl HandoffStep {
    pub(crate) fn perform(self, state: &Arc<AppState>, path: &str, arm: impl FnOnce()) -> String {
        state.core.lock().settings.codex_project = Some(path.to_owned());
        tauri::async_runtime::block_on(async {
            let run = |request| access(state, "settings", project_key(path), Period::Checkpoint, request);
            let view = run(Request::Read).await.unwrap();
            assert_eq!(view["saved"], true);
            let operation = match self {
                Self::Read => return view.to_string(),
                Self::Goal => Request::Record(1, Entry { capability_id: None, ..entry(Kind::Goal, "逐日核对观测记录") }),
                Self::Confirm(version) => Request::Acknowledge(version),
            };
            // Exclude initial discovery and a possible daily sampling write.
            arm();
            match run(operation).await {
                Ok(updated) => updated.to_string(),
                Err(error) => {
                    assert!(error.contains("版本") || error.contains("变化"), "unexpected failure: {error}");
                    "stale".into()
                }
            }
        })
    }
}

/// Time the settings command with a real, read-only checkout and a fresh
/// profile. Excludes application launch, webview startup and layout.
#[test]
#[ignore = "Windows Tauri integration, sample only this repository in a dedicated process"]
fn windows_handoff_checkout() {
    let dir = tempfile::tempdir().unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().canonicalize().unwrap();
    let path = root.to_str().unwrap().trim_start_matches(r"\\?\");
    let key = project_key(path);
    let mut context = tauri::generate_context!();
    context.config_mut().app.windows.clear();
    let app = tauri::Builder::default().any_thread().build(context).unwrap();
    let state = AppState::init_in(app.handle(), dir.path().to_owned()).unwrap();
    state.core.lock().settings.codex_project = Some(path.to_owned());
    tauri::async_runtime::block_on(async {
        let mut times = vec![];
        let mut first = None;
        for _ in 0..6 {
            let at = std::time::Instant::now();
            let view = access(&state, "settings", key.clone(), Period::Checkpoint, Request::Read).await.unwrap();
            times.push(at.elapsed().as_millis());
            assert_eq!(view["saved"], true);
            assert_eq!(view["version"], 1, "keep checkout stable during this test");
            assert_eq!(view["acknowledgedVersion"], Value::Null);
            assert!(view["passed"].as_array().unwrap().is_empty());
            assert!(view["pending"].as_array().unwrap().is_empty());
            let caps = view["capabilities"].as_array().unwrap();
            assert!(caps.iter().any(|c| c["id"].as_str().is_some_and(|s| s.starts_with("flow-"))));
            assert!(caps.iter().all(|c| !c["evidence"].as_array().unwrap().is_empty()));
            assert!(view["history"]["count"].as_u64().unwrap() > 0);
            if let Some(prev) = &first {
                assert_eq!(prev, &view);
            } else {
                first = Some(view);
            }
        }
        let first = first.unwrap();
        // Only the isolated, branch-bound checkout projection is exported.
        // This process never opens the installed profile or a user's decisions.
        if std::env::var("KVBA_EXPORT_LOCAL_HANDOFF").as_deref() == Ok("1") {
            let output = fixture_dir("handoff-checkout");
            fs::create_dir_all(&output).unwrap();
            fs::write(output.join("view.json"), serde_json::to_vec_pretty(&first).unwrap()).unwrap();
        }
        let names = first["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["id"].as_str().is_some_and(|id| id.starts_with("flow-")))
            .map(|c| c["name"].as_str().unwrap())
            .join(" / ");
        println!("Workflows: {names}");
        let data = state.core.lock();
        let inv = data.projects[&key].project.timeline.inventory.as_ref().unwrap();
        times[1..].sort_unstable();
        println!(
            "checkout sampled={} omitted={} caps={} IPC bytes={} first={} ms repeat median={} ms",
            inv.files.len(),
            inv.omitted,
            inv.capabilities.len(),
            serde_json::to_vec(&first).unwrap().len(),
            times[0],
            times[3]
        );
        assert!(data.projects[&key].work_units.is_empty());
        assert_eq!(data.projects[&key].displayed.len(), 1);
    });
}

#[test]
#[ignore = "Windows Tauri integration, run in a dedicated test process"]
fn windows_handoff_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let root = repo.path().canonicalize().unwrap();
    let path = root.to_str().unwrap().trim_start_matches(r"\\?\");
    assert!(std::process::Command::new("git").args(["init", "--quiet", "--template=", path]).status().unwrap().success());
    let key = project_key(path);
    fs::write(root.join("README.md"), "# Tide\n\n接收潮位记录，整理每日观测清单。\n").unwrap();
    fs::write(root.join("package.json"), r#"{"name":"tide","version":"1.0.0","scripts":{"test":"never-execute-this"}}"#).unwrap();
    let mut context = tauri::generate_context!();
    context.config_mut().app.windows.clear();
    let app = tauri::Builder::default().any_thread().build(context).unwrap();
    let init = || {
        let state = AppState::init_in(app.handle(), dir.path().to_owned()).unwrap();
        state.core.lock().settings.codex_project = Some(path.to_owned());
        state
    };
    tauri::async_runtime::block_on(async {
        let state = init();
        let period = Period::Checkpoint;
        assert!(access(&state, "capsule-panel", key.clone(), period, Request::Read).await.is_err());
        assert!(access(&state, "settings", "../projects".into(), period, Request::Read).await.is_err());
        assert!(access(&state, "settings", "a".repeat(16), period, Request::Read).await.is_err());
        let run = |request| access(&state, "settings", key.clone(), period, request);
        let first = run(Request::Read).await.unwrap();
        assert_eq!(first["saved"], true);
        assert_eq!(first["version"], 1);
        assert_eq!(first["acknowledgedVersion"], Value::Null);
        assert!(first["capabilities"].as_array().unwrap().len() >= 2);
        assert!(!first.to_string().contains("never-execute-this"));
        assert_eq!(run(Request::Read).await.unwrap()["version"], 1);
        let goal = Entry { capability_id: None, ..entry(Kind::Goal, "每周汇总观测记录") };
        let (a, b) = tokio::join!(run(Request::Record(1, goal.clone())), run(Request::Record(1, goal)));
        assert_ne!(a.is_ok(), b.is_ok(), "only one save may use the displayed version");
        assert_eq!(a.or(b).unwrap()["version"], 2);
        let next = run(Request::Acknowledge(1)).await.unwrap();
        assert_eq!(next["acknowledgedVersion"], 1);
        assert_eq!(next["version"], 2);
        assert_eq!(next["decisions"].as_array().unwrap().len(), 1);
        assert!(next["changes"].to_string().contains("每周汇总"));
        let disk = state.project_dir(path).join(store::COGNITION_FILE);
        let duplicate = AppState::init_in(app.handle(), dir.path().to_owned()).err().expect("one writer per profile");
        assert!(duplicate.is::<crate::state::lease::Busy>());
        drop(state);
        let restarted = init();
        let view = access(&restarted, "settings", key.clone(), period, Request::Read).await.unwrap();
        assert_eq!(view["purpose"], "每周汇总观测记录");
        assert_eq!(view["version"], 2);
        assert_eq!(view["acknowledgedVersion"], 1);
        assert_eq!(view["changes"], next["changes"]);
        restarted.core.lock().settings.codex_project = None;
        let mut link = entry(Kind::Link, "");
        link.subject = Some("previously-visible".into());
        let before = fs::read(&disk).unwrap();
        let rejected = access(&restarted, "settings", key.clone(), period, Request::Record(2, link)).await.unwrap_err();
        assert!(rejected.contains("连接"), "a stale editor cannot associate a check after disconnect: {rejected}");
        assert_eq!(fs::read(&disk).unwrap(), before);
        restarted.core.lock().settings.codex_project = Some(path.to_owned());
        let mut constraint = entry(Kind::Constraint, "不要发送原始记录");
        constraint.capability_id = None;
        fs::write(&disk, b"broken").unwrap();
        assert!(access(&restarted, "settings", key.clone(), period, Request::Record(2, constraint)).await.is_err());
        assert_eq!(restarted.core.lock().projects[&key].project.revision, 2);
        assert_eq!(fs::read(&disk).unwrap(), b"broken");
        drop(restarted);
        let blocked = init();
        let volatile = access(&blocked, "settings", key.clone(), period, Request::Read).await.unwrap();
        assert_eq!(volatile["saved"], false);
        assert_eq!(fs::read(&disk).unwrap(), b"broken");
    });
}
