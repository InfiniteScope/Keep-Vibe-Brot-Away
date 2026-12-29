use super::*;

fn diff(path: &str, old: &str, new: &str) -> Vec<Item> {
    observations::summarize(&[Pair { path: path.into(), old: old.into(), new: new.into() }])
}

#[test]
fn workspace_proofs_must_match_the_recorded_base_and_changed_files() {
    let mut changes = ChangeSet {
        base_ref: Some("a".repeat(40)),
        scope: ChangeScope::WorktreeAtTurnEnd,
        files: vec![FileChange { path: "package.json".into(), ..Default::default() }],
        ..Default::default()
    };
    let pairs = ["package.json", "another/package.json"].map(|path| Pair {
        path: path.into(),
        old: r#"{"name":"test","private":true}"#.into(),
        new: r#"{"name":"test","private":false}"#.into(),
    });
    // Preview may consult unchanged files. Only stored proofs must belong
    // to this snapshot. Legacy page-only records have no batch to validate.
    let batch = Batch::analyze(&changes, &pairs, None);
    assert_eq!(batch.files.len(), 1);
    changes.review = Some(batch.page(&changes, None, true));
    assert!(changes.complete_review().is_some());
    changes.review.as_mut().unwrap().evidence = Some(batch);
    assert_eq!(changes.complete_review().unwrap().workspace_items()[0].kind, Kind::Publish);

    let mut wrong_base = changes.clone();
    wrong_base.base_ref = Some("b".repeat(40));
    assert!(wrong_base.complete_review().is_none());
    let mut wrong_path = changes.clone();
    wrong_path.files[0].path = "another/package.json".into();
    assert!(wrong_path.complete_review().is_none());
    changes.review.as_mut().unwrap().evidence.as_mut().unwrap().range = Some(commits::Range { head: "b".repeat(40), count: 1, at: 1700000000 });
    assert!(changes.complete_review().is_none());
}

#[test]
fn protocol_requires_both_identity_checks_and_an_actual_send() {
    use Kind::PrivateRecipient;
    const SOURCE: &str = include_str!("../../briefing/qq/onebot.rs");
    let has = |path: &str, old: &str, new: &str| diff(path, old, new).iter().any(|i| i.kind == PrivateRecipient);
    assert!(has("src/socket.rs", "", SOURCE));
    let changed = SOURCE.replace("self.owner != Some(incoming.user) || ", "");
    let mut edits = diff("src/socket.rs", SOURCE, &changed);
    assert!(edits.iter().any(|i| i.kind == Kind::RecipientRecheck));
    assert!(!diff("src/socket.rs", "", &changed).iter().any(|i| i.kind == Kind::RecipientRecheck));
    for i in 1..=8 {
        let mut secondary = edits[0].clone();
        secondary.kind = Kind::Rename;
        secondary.title = format!("改名 {i}");
        edits.insert(0, secondary);
    }
    let review = compare(&ChangeSet::default(), None, edits);
    assert_eq!(review.page.items[0].kind, Kind::RecipientRecheck);
    for edit in [
        SOURCE.replace("owner == m.user", "true"),
        SOURCE.replace("self.owner != Some(incoming.user)", "false"),
        SOURCE.replace("let params = json!", "let example = json!"),
        SOURCE.replace("\"user_id\":owner", "\"user_id\":other.user"),
        SOURCE.replace("let owner = self.owner", "let owner = other.owner"),
        SOURCE.replace("self.send_to_owner(text)", "send_elsewhere(text)"),
        SOURCE.replace("self.call(\"send_private_msg\", params)", "send_elsewhere(params)"),
        SOURCE.replace("impl OneBot {", "#[cfg(test)] impl OneBot {"),
        format!("mod preview {{ {SOURCE} }}"),
        format!("/* {SOURCE} */"),
    ] {
        assert_ne!(edit, SOURCE);
        assert!(!has("src/socket.rs", "", &edit));
    }
    assert!(!has("fixtures/socket.rs", "", SOURCE));
    assert!(!has("src/socket.rs", SOURCE, &format!("// harmless\n{SOURCE}")));
    let direct = r#"impl OneBot {
        fn accept() { input.filter(|m| self.owner.is_none_or(|owner| owner == m.user)) }
        fn reply() {
            reject_if!(self.owner != Some(incoming.user) || !incoming.fresh(), REPLY);
            let params = json!({"user_id":incoming.user, "message":text});
            self.call("send_private_msg", params).await
        }
    }"#;
    assert!(has("src/socket.rs", "", direct));
    assert!(!has("src/socket.rs", "", &direct.replace("\"user_id\":incoming.user", "\"user_id\":other.user")));
}

#[test]
fn a_successful_exit_is_not_evidence_that_tests_ran() {
    let before = r#"{"scripts":{"test":"vitest run"}}"#;
    let skipped = r#"{"scripts":{"test":"exit 0"}}"#;
    let moved = r#"{"scripts":{"test":"exit 0","pretest":"vitest run"}}"#;
    let changes = diff("package.json", before, skipped);
    assert_eq!(changes[0].kind, Kind::SkippedTests);
    assert!(changes[0].focus().unwrap().check.contains("故意失败"));
    for (a, b) in [(before, moved), ("", skipped), (before, r#"{"scripts":{"test":"vitest run || exit 0"}}"#)] {
        assert!(!diff("package.json", a, b).iter().any(|i| i.kind == Kind::SkippedTests));
    }
}

#[test]
fn do_not_infer_the_delivery_order_from_a_method_name_or_an_early_session_write() {
    use Kind::{AccountSwitch, ReplyOrder};
    const SOURCE: &str = include_str!("../../briefing/qq/gateway.rs");
    let has = |code: &str, k| diff("src/gateway.rs", "", code).iter().any(|i| i.kind == k);
    assert!(has(SOURCE, AccountSwitch) && has(SOURCE, ReplyOrder));
    assert!(!has(&SOURCE.replace("client.bot !=", "client.bot =="), AccountSwitch));
    assert!(!has(&SOURCE.replace("match client.reply", "self.session = next.clone(); match client.reply"), ReplyOrder));
    assert!(!has(&SOURCE.replace("self.session = next;", ""), ReplyOrder));
    assert!(!has(&SOURCE.replace("client.reply(", "notify("), ReplyOrder));
    assert!(!has(&SOURCE.replace("next.reply(", "notify("), ReplyOrder));
    assert!(!has(&SOURCE.replace("continue;", "break;"), ReplyOrder));
    assert!(!has(&SOURCE.replace("continue;", "self.session = next; continue;"), ReplyOrder));
    let direct = r#"impl Worker {
        fn connect() {
            OneBot::connect();
            loop {
                let mut next = self.session.clone();
                next.reply();
                if let Err(error) = client.reply().await { continue; }
                self.session = next;
            }
        }
    }"#;
    assert!(has(direct, ReplyOrder));
    assert!(!has(
        &direct.replace("if let Err(error) = client.reply", "self.session = next.clone(); if let Err(error) = client.reply"),
        ReplyOrder
    ));
}

#[test]
fn time_boundary_is_computed_from_evidence_never_rendered_from_source_text() {
    let src = "const LOCAL_TTL_SECS: i64 = 5 * 60; fn live(age:i64)->bool{age < LOCAL_TTL_SECS}";
    let mut observation = diff("src/private.rs", "", src).into_iter().find(|i| i.kind == Kind::Timing).unwrap();
    let f = observation.focus().unwrap();
    assert!(f.question.contains("5 分钟") && f.check.contains("299、300、301"));
    assert!(!serde_json::to_string(&f).unwrap().contains("LOCAL_TTL_SECS"));
    for tampered in ["LOCAL_TTL_SECS · 300 秒 EXTRA", "LOCAL_TTL_SECS · 999999999999999999 小时", "LOCAL_TTL_SECS · 0 秒"] {
        observation.sources[0].detail = tampered.into();
        assert!(observation.focus().is_none());
    }
}

#[test]
fn a_removed_type_gate_displaces_the_generic_build_question_only_on_a_proven_transition() {
    let before = r#"{"scripts":{"build":"vue-tsc --noEmit && vite build"}}"#;
    let after = r#"{"scripts":{"build":"vite build","test":"vitest"}}"#;
    let changes = diff("package.json", before, after);
    let gate = changes.iter().find(|i| i.kind == Kind::TypeGate).unwrap();
    assert!(gate.focus().unwrap().question.contains("类型错误"));
    let other = changes.iter().flat_map(Item::entries).map(|(_, s, _)| s.0).collect_vec();
    assert_eq!(other, ["test"]);
    let moved = r#"{"scripts":{"prebuild":"vue-tsc --noEmit","build":"vite build"}}"#;
    assert!(!diff("package.json", before, moved).iter().any(|i| i.kind == Kind::TypeGate));
    assert!(!diff("package.json", &before.replace("vue-tsc", "echo vue-tsc"), after).iter().any(|i| i.kind == Kind::TypeGate));
}

#[tokio::test]
async fn clean_end_reads_just_the_committed_trees_even_if_the_worktree_changes_later() {
    use crate::workunit::git;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let repo = root.to_str().unwrap().trim_start_matches(r"\\?\");
    assert!(git::git_command(repo, &["init", "--quiet", "--template="]).status().await.unwrap().success());
    for (stamp, data) in [(1700000000, r#"{"name":"test","private":true}"#), (1700000600, r#"{"name":"test","private":false}"#)] {
        std::fs::write(root.join("package.json"), data).unwrap();
        assert!(git::git_command(repo, &["add", "--", "package.json"]).status().await.unwrap().success());
        let date = format!("@{stamp} +0000");
        let args = [
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "core.hooksPath=.git/no-hooks",
            "-c",
            "commit.gpgSign=false",
            "commit",
            "-qm",
            "fixture",
        ];
        assert!(git::git_command(repo, &args).env("GIT_COMMITTER_DATE", &date).env("GIT_AUTHOR_DATE", &date).status().await.unwrap().success());
    }
    let end = git::collect_linked(repo).await;
    assert!(end.files.is_empty());
    assert!(matches!(capture::start(repo, now_ts()).await, Start::Observed { dirty: false, .. }));
    assert!(matches!(capture::start(repo, now_ts() - 99).await, Start::Late));
    let mut window = CommitWindow { id: "unit".into(), head: end.base_ref.unwrap(), start: 1700000300, end: 1700000650 };
    let dirty = r#"{"name":"test","private":true,"scripts":{"test":"never"}}"#;
    std::fs::write(root.join("package.json"), dirty).unwrap();
    assert!(matches!(capture::start(repo, now_ts()).await, Start::Observed { dirty: true, .. }));
    let page = committed(repo, &window).await.unwrap();
    let (_, batch) = commits::inspect_range(repo, &window, None).await.unwrap();
    let base = batch.base.clone().unwrap();
    let mut changes = git::collect_linked(repo).await;
    changes.review = inspect(repo, &changes, None, false).await;
    let mut u = WorkUnit {
        id: "wu_0000000000000001".into(),
        project_id: "proj_test".into(),
        session_id: "s".into(),
        agent: crate::codex::EMITTER.into(),
        goal: String::new(),
        mode: WorkUnitMode::Control,
        start_at: window.start,
        end_at: window.end,
        events: vec![],
        active_since: None,
        change_set: changes,
        tests: vec![],
        executions: vec![],
    };
    finish(repo, &mut u, None, Start::Observed { head: base.clone(), dirty: false }).await;
    let proof = committed_batch(&u).unwrap();
    assert_eq!(proof.checked().next().unwrap().item.kind, Kind::Publish);
    let working = u.change_set.complete_review().unwrap();
    assert!(working.page.committed.is_none());
    assert!(working.workspace_items().iter().all(|o| o.kind != Kind::Publish));
    assert_eq!(working.evidence.as_ref().unwrap().files[0].before, proof.files[0].after);
    assert_ne!(working.evidence.as_ref().unwrap().files[0].after, proof.files[0].after);
    let mut altered = u.clone();
    altered.change_set.review.as_mut().unwrap().committed.as_mut().unwrap().files.clear();
    assert_eq!(committed_batch(&altered).unwrap().checked().count(), 0);
    altered.change_set.review.as_mut().unwrap().start = Some(Start::Shared);
    assert!(committed_batch(&altered).is_none());
    assert!(commits::inspect_range(repo, &window, Some(&"a".repeat(40))).await.is_none());
    assert!(window.matches(&page));
    assert_eq!(page.items.iter().map(|i| i.kind).collect_vec(), [Kind::Publish]);
    assert_eq!(std::fs::read_to_string(root.join("package.json")).unwrap(), dirty);
    // The uncommitted tail and the two committed trees have separate scopes.
    // An otherwise empty whitespace edit cannot erase the package rule change.
    std::fs::write(root.join("package.json"), r#"{"name":"test","private":false} "#).unwrap();
    let mut tail = git::collect_linked(repo).await;
    assert!(tail.formatting_only && !tail.files.is_empty());
    tail.review = inspect(repo, &tail, None, false).await;
    u.change_set = tail;
    finish(repo, &mut u, None, Start::Observed { head: base, dirty: false }).await;
    assert!(u.change_set.complete_review().unwrap().workspace_items().is_empty());
    assert!(committed_batch(&u).is_some_and(|b| b.checked().any(|o| o.item.kind == Kind::Publish)));
    window.start = 1700000601;
    assert!(committed(repo, &window).await.is_none());
    window.head = "HEAD".into();
    assert!(committed(repo, &window).await.is_none());
}
