use super::*;

#[test]
fn the_settings_command_is_bound_to_one_grant_and_starts_without_replay() {
    let (service, dir) = (Briefings::default(), tempfile::tempdir().unwrap());
    let mut turn = unit(1, "internal.rs");
    crate::briefing::tests::add_check(&mut turn, TestStatus::Failed);
    let p = project_for(&service, &dir, &snap(vec![turn]));
    let pair = || {
        let preview = p.preview(Proposal::Qq { channel: bind(KEY) }).unwrap();
        p.apply(Action::Confirm { token: preview["token"].as_str().unwrap().into() }).unwrap();
        let view = p.status(false).unwrap();
        assert_eq!(
            view["qq"]["options"],
            json!({"mode":"off","dailyHour":20,"quietStart":22,"quietEnd":8,"dialogue":false,"source":false,"model":false,"excerpts":false})
        );
        view["qq"]["revision"].as_str().unwrap().to_owned()
    };
    let first = pair();
    let settings = |rev: &str| {
        json!({"kind":"qqOptions","revision":rev,"options":{
            "mode":"live","dailyHour":19,"quietStart":0,"quietEnd":0,"dialogue":true,"model":false,"source":true,"excerpts":false
        }})
    };
    let apply = |v| p.apply(serde_json::from_value::<Action>(v).unwrap());
    assert!(apply(settings(&first)).is_ok());
    assert!(apply(settings(&first)).is_err());
    let book = p.view().unwrap();
    assert!(!book.mobile.is_empty());
    assert!(super::super::push::batch(&p, &book, Utc::now()).items.is_empty());
    let second = book.qq_revision();
    let other = Project::new(KEY.into(), p.directory.clone());
    other.refresh().unwrap();
    assert_eq!(other.view().unwrap().qq_revision(), second);
    assert!(other.view().unwrap().qq_options.source);
    assert!(!fs::read_to_string(p.directory.join(STORE)).unwrap().contains("internal.rs"));
    for (name, bad) in [("mode", json!("flood")), ("dailyHour", json!(24)), ("dialogue", json!(false)), ("excerpts", json!(true))] {
        let mut invalid = settings(&second);
        invalid["options"][name] = bad;
        assert!(apply(invalid).is_err());
    }
    p.apply(Action::DisableQq).unwrap();
    let book = p.view().unwrap();
    assert!(book.qq_receipt.is_none() && book.qq_options.inactive() && book.qq_revision.is_none());
    assert!(apply(settings(&second)).is_err());
    let next = pair();
    assert_ne!(first, next);
    assert!(apply(settings(&second)).is_err());
    assert!(apply(settings(&next)).is_ok());
}

// Exercise the actual app's weak project link, preference revisions, budget,
// source review and model transport. The app has no windows and no watchers.
#[cfg(windows)]
#[test]
#[ignore = "Windows Tauri integration: run separately with a temporary profile and localhost"]
fn windows_project_question_round_trip() {
    use crate::workunit::git;
    use axum::{Json, Router, routing::post};
    let profile = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let root = repo.path().canonicalize().unwrap();
    let path = root.to_str().unwrap().trim_start_matches(r"\\?\");
    let key = project_key(path);
    git::init_fixture(path);
    let code = root.join("handler.ts");
    let manifest = root.join("package.json");
    fs::write(&code, "function login() {\n    return database.lookup(userId);\n}\n").unwrap();
    fs::write(&manifest, r#"{"name":"test","dependencies":{}}"#).unwrap();
    for args in [vec!["add", "-f", "--", "handler.ts", "package.json"], vec!["commit", "-qm", "Start with a database"]] {
        let mut cmd = git::git_command(
            path,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "core.hooksPath=.git/no-hooks",
                "-c",
                "commit.gpgSign=false",
            ],
        )
        .into_std();
        assert!(cmd.args(args).output().unwrap().status.success());
    }
    fs::write(&code, "function login() {\n    return redis.get(userId);\n}\n").unwrap();
    fs::write(&manifest, r#"{"name":"test","dependencies":{"redis":"1.0.0"}}"#).unwrap();
    let mut context = tauri::generate_context!();
    context.config_mut().app.windows.clear();
    let app = tauri::Builder::default().any_thread().build(context).unwrap();
    crate::crypto::Keyring::new(profile.path()).set("openai", "local-fake-key").unwrap();
    let state = AppState::init_in(app.handle(), profile.path().to_owned()).unwrap();
    tauri::async_runtime::block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        let router = Router::new().route(
            "/chat/completions",
            post(move |Json(body): Json<Value>| async move {
                tx.send(body["messages"][1]["content"].as_str().unwrap().to_owned()).await.unwrap();
                let piece = json!({"answer":"新旧实现涉及不同的存储方式。","refs":[1,2]});
                let packet = json!({"choices":[{"delta":{"content":piece.to_string()}}]});
                format!("data: {packet}\n\ndata: [DONE]\n\n")
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let mut u = unit(1, "");
        u.project_id = format!("proj_{key}");
        u.change_set = git::collect(path).await;
        u.change_set.review = review::inspect(path, &u.change_set, None, false).await;
        {
            let mut core = state.core.lock();
            core.settings.codex_project = Some(path.into());
            core.settings.provider = "openai".into();
            core.settings.model = "fixture".into();
            core.settings.base_url = Some(base);
            core.project_live(path).work_units.push_back(u.clone());
        }
        let snapshot = CognitionSnapshot::new(key.clone(), vec![u], vec![]);
        let p = project_for(&state.briefings, &profile, &snapshot);
        let preview = p.preview(Proposal::Qq { channel: bind(&key) }).unwrap();
        p.apply(Action::Confirm { token: preview["token"].as_str().unwrap().into() }).unwrap();
        let change = |excerpts| {
            let revision = p.status(false).unwrap()["qq"]["revision"].as_str().unwrap().to_owned();
            let options = QqOptions { dialogue: true, source: true, model: true, excerpts, ..Default::default() };
            p.apply(Action::QqOptions { revision, options }).unwrap();
        };
        let ask = || async {
            let book = p.view().unwrap();
            let identity = Identity::desktop();
            let mut s = Session::confirm(&key, identity.clone()).unwrap();
            let now = Utc::now();
            let item = book.qq_alerts.iter().find(|a| a.reading.title.contains("Redis")).expect("real manifest addition");
            let codes = s.note_push(&book, &[item], now);
            s.recheck(&p, &book, now);
            let q = format!("问 {} 以前怎么做的", codes[0]);
            let text = s.reply(&identity, &book, &q, now).unwrap();
            s.enrich(&p, &book, text).await
        };
        for share in [false, true] {
            change(share);
            let answer = ask().await;
            assert!(answer.contains("模型解读"), "{answer}");
            let request = timeout(LIMIT, rx.recv()).await.unwrap().unwrap();
            assert!(request.contains("源码对照") && request.contains("提交历史"), "{request}");
            assert_eq!(request.contains("redis.get"), share);
            assert!(!contains_any(&request, &["handler.ts", "local-fake-key", "sk-FAKE"]));
        }
        state.core.lock().settings.model = "other-model".into();
        assert_eq!(p.status(false).unwrap()["qq"]["excerptsStale"], true);
        assert!(ask().await.contains("重新授权"));
        assert!(rx.try_recv().is_err());
        // A watch only needs the structured local diff. No extra model
        // calls, even when the user previously opted into model answers.
        p.apply(Action::QqWatch { revision: p.view().unwrap().watch_revision(), operation: "add".into(), value: "Redis 故障".into() }).unwrap();
        fs::write(&code, "async function read() { try {return await redis.get(key);} catch(e) { return db.find(key); } }").unwrap();
        let mut v = unit(2, "");
        v.project_id = format!("proj_{key}");
        v.change_set = git::collect(path).await;
        v.change_set.review = review::inspect(path, &v.change_set, Some(&snapshot.work_units[0]), false).await;
        state.core.lock().project_live(path).work_units.push_back(v.clone());
        let data = CognitionSnapshot::new(key.clone(), vec![snapshot.work_units[0].clone(), v], vec![]);
        cognition_store::save(&p.directory, &key, &data).unwrap();
        let scan = super::super::watch::scan(&p).await;
        assert!(scan.is_some());
        p.refresh_with(scan).unwrap();
        let status = p.status(false).unwrap();
        let row = &status["qq"]["watches"][0];
        assert_eq!(row["status"], "已改动，待验证", "{row}");
        assert!(row["summary"].as_str().unwrap().contains("回退"), "{row}");
        let wire = fs::read_to_string(p.directory.join(STORE)).unwrap();
        assert!(!contains_any(&wire, &["redis.get", "handler.ts", "db.find", "local-fake-key"]));
        assert!(rx.try_recv().is_err());
        let options = QqOptions { dialogue: true, ..Default::default() };
        p.apply(Action::QqOptions { revision: status["qq"]["revision"].as_str().unwrap().to_owned(), options }).unwrap();
        assert!(super::super::watch::scan(&p).await.is_none());
        assert!(p.view().unwrap().qq_alerts.iter().all(|e| e.category != "关注进展"));
        server.abort();
    });
}
