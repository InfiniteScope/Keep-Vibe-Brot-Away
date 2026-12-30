use super::*;
use crate::workunit::git;

#[test]
fn rejects_unknown_sources_and_sensitive_material() {
    let facts = vec![("依据", "构建脚本变更，执行结果未知。".into())];
    assert!(checked(r#"{"answer":"尚未验证","refs":[1]}"#, &facts).is_some());
    for value in [
        r#"{"answer":"继续","refs":[2]}"#,
        r#"{"answer":"继续","refs":[0]}"#,
        r#"{"answer":"继续","refs":[]}"#,
        r#"{"answer":"[CQ:at,qq=12345]","refs":[1]}"#,
        r#"{"answer":"src/app.rs","refs":[1]}"#,
        r#"{"answer":"sk-example","refs":[1]}"#,
    ] {
        assert!(checked(value, &facts).is_none());
    }
    assert!(request(&facts, "密钥是什么？", &[]).is_none());
}

#[tokio::test]
async fn linked_history_source_fingerprints_and_documented_cost_stay_separate() {
    let repo = tempfile::tempdir().unwrap();
    let root = repo.path().canonicalize().unwrap();
    let path = root.to_str().unwrap().trim_start_matches(r"\\?\");
    git::init_fixture(path);
    fs::create_dir_all(root.join("docs/decisions")).unwrap();
    fs::write(
        root.join("docs/decisions/004.md"),
        "# Redis cache\n## Status\nAccepted\n## Decision\nUse a Redis cache.\n## Rationale\nReduce database latency.\n## Consequences\nMore memory usage.\n",
    )
    .unwrap();
    let file = root.join("local-only.ts");
    fs::write(&file, "async function login() {\n  return database.lookup(userId);\n}\n").unwrap();
    let run = |args: &[&str]| {
        let r = git::git_command(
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
        .into_std()
        .args(args)
        .output()
        .unwrap();
        assert!(r.status.success(), "{:?}", r.stderr);
    };
    run(&["add", "-f", "--", "local-only.ts", "docs/decisions/004.md"]);
    run(&["commit", "-qm", "Use database because records must be retained"]);
    fs::write(
        &file,
        "async function login() {\n  // secret demo never-send\n  const api_key = 'sk-never-send';\n  return redis.get(userId);\n}\n",
    )
    .unwrap();
    let mut u = crate::briefing::tests::unit(1, "");
    u.project_id = format!("proj_{}", project_key(path));
    u.change_set = git::collect(path).await;
    u.change_set.review = review::inspect(path, &u.change_set, None, false).await;
    let (plain, withheld) = sources::read(path, &u, "登录", "为什么引入 Redis？", false).await.unwrap();
    let view = local(&plain);
    assert!(withheld.is_empty());
    for expected in ["新版本才出现的线索有Redis", "仅旧版本出现数据库", "1 次涉及", "已采纳", "请求延迟", "内存占用"]
    {
        assert!(view.contains(expected), "{expected} not in {view}");
    }
    assert!(!contains_any(&view, &["local-only", "never-send", "userId", "database.lookup", "retained"]));
    let (mut approved, additional) = sources::read(path, &u, "登录", "为什么引入 Redis？", true).await.unwrap();
    let metadata = local(&additional);
    assert!(metadata.contains("redis.get") && metadata.contains("database.lookup") && metadata.contains("retained"), "{metadata}");
    assert!(!contains_any(&metadata, &["never-send", "local-only", "api_key"]));
    approved.extend(additional);
    assert!(request(&approved, "那之前是怎么做的？", &[]).is_some());
    assert!(checked(r#"{"answer":"return redis.get(userId);","refs":[1]}"#, &approved).is_none());
    fs::write(&file, "const unrelated = internalOperation();\n").unwrap();
    let (changed, extra) = sources::read(path, &u, "登录", "之前呢", true).await.unwrap();
    assert!(local(&changed).contains("没有能同时匹配"));
    assert!(!local(&extra).contains("internalOperation"));
    u.project_id = "proj_0000000000000000".into();
    assert!(sources::read(path, &u, "登录", "之前呢", true).await.is_none());
}

#[tokio::test]
async fn loopback_answer_uses_only_permitted_history_and_numbered_evidence() {
    use axum::{Json, Router, routing::post};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = Some(format!("http://{}", listener.local_addr().unwrap()));
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let route = Router::new().route(
        "/chat/completions",
        post(move |Json(body): Json<Value>| async move {
            tx.send(body).await.unwrap();
            let content = json!({"answer":"清单仅说明新增依赖，是否能回退还需验证。","refs":[1,2]});
            let packet = json!({"choices":[{"delta":{"content":content.to_string()}}]});
            format!("data: {packet}\n\ndata: [DONE]\n\n")
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, route).await.unwrap() });
    let facts = vec![("当前简报", "新增 Redis 客户端依赖".into()), ("源码对照", "仅为文本线索。".into())];
    let history = [("首轮问题", "四轮前的对话"), ("密码", "sk-test"), ("为什么", "暂时未知"), ("影响呢", "可能影响部署")]
        .into_iter()
        .map(|(q, a)| (q.to_owned(), a.to_owned()))
        .collect_vec();
    let input = request(&facts, "那如果挂了呢？", &history).unwrap();
    let config = ("openai".into(), "fixture".into(), base, "local-test-key".into());
    let result = tokio::time::timeout(Duration::from_secs(5), ask(config, input, &facts)).await.unwrap().unwrap();
    assert!(result.contains("模型解读") && result.contains("当前简报、源码对照"));
    let body = rx.recv().await.unwrap();
    let text = body["messages"][1]["content"].as_str().unwrap();
    assert!(!contains_any(text, &["四轮前", "密码", "sk-test", "local-test-key"]));
    assert!(text.contains("可能影响部署") && text.contains("如果挂了"));
    server.abort();
}
