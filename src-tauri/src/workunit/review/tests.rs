use super::*;

fn pair(path: &str, old: &str, new: &str) -> files::Pair {
    files::Pair { path: path.to_owned(), old: old.to_owned(), new: new.to_owned() }
}

#[tokio::test]
#[ignore = "requires local repository history through 05b0db6"]
async fn replay_change_cards() {
    use crate::workunit::git;
    use std::collections::BTreeMap;
    async fn git_output(args: &[&str]) -> String {
        let output = git::git_command("..", args).output().await.unwrap();
        assert!(output.status.success(), "repository history unavailable");
        String::from_utf8(output.stdout).unwrap()
    }
    let commits = git_output(&["rev-list", "--parents", "--no-merges", "--reverse", "05b0db6553fbd2aef68fc0e4505fef455347e4ca"]).await;
    let mut nonempty = 0;
    let mut cards = 0;
    let mut kinds = BTreeMap::<Kind, usize>::new();
    let mut titles = std::collections::BTreeSet::new();
    let mut repeated = 0;
    let mut stream_regression = false;
    let mut sets = vec![];
    for line in commits.lines() {
        let mut words = line.split_whitespace();
        let sha = words.next().unwrap();
        let stat = git_output(&["show", "--format=", "--no-ext-diff", "--no-textconv", "--no-renames", "--numstat", sha, "--"]).await;
        let mut paths = BTreeMap::new();
        git::merge_numstat(&mut paths, stat.as_bytes());
        if paths.is_empty() {
            continue;
        }
        nonempty += 1;
        let changes = ChangeSet {
            scope: ChangeScope::WorktreeAtTurnEnd,
            files: paths.into_values().collect(),
            base_ref: words.next().map(str::to_owned),
            head_ref: Some(sha.to_owned()),
            ..Default::default()
        };
        let pairs = tokio::time::timeout(std::time::Duration::from_secs(10), files::history("..", &changes)).await.unwrap().unwrap();
        let mut items = observations::summarize(&pairs);
        items.retain(|i| i.kind.automatic());
        let review = compare(&changes, None, items);
        let page = review.page.clone();
        sets.push(ChangeSet { review: Some(review), ..changes });
        if sha == "6cc84e4be6a3ccb1e48c913860937b4190e2a38c" {
            let stream = page.items.iter().find(|i| i.kind == Kind::Stream).unwrap();
            let file = pairs.iter().find(|f| f.path == "src-tauri/src/llm/providers.rs").unwrap();
            assert!(stream.title.contains("漏行") && stream.title.contains("乱码"));
            for needle in ["multi_line_chunk", "multibyte_char_split"] {
                let evidence = stream.sources.iter().find(|s| s.detail.contains(needle)).unwrap();
                assert_eq!(evidence.path, file.path);
                let declaration = file.new.lines().nth(evidence.line.unwrap() - 1).unwrap();
                assert!(declaration.contains(needle));
            }
            stream_regression = true;
        }
        if page.items.is_empty() {
            continue;
        }
        cards += 1;
        for item in &page.items {
            assert!(!item.title.is_empty() && !item.impact.is_empty() && !item.check.is_empty());
            assert!(!item.sources.is_empty() && item.sources.iter().all(|s| pairs.iter().any(|p| p.path == s.path)));
            assert!(!item.title.contains("项目级选择"));
            *kinds.entry(item.kind).or_default() += 1;
            repeated += usize::from(!titles.insert(item.title.clone()));
        }
        eprintln!("{} | {} | {}", &sha[..7], page.items.len(), page.items[0].title);
    }
    assert_eq!(nonempty, 30);
    assert!(stream_regression);
    crate::briefing::verify_history(sets);
    assert!(cards > 0 && cards < nonempty);
    eprintln!("nonempty={nonempty} cards={cards} quiet={} duplicate_titles={repeated} kinds={kinds:?}", nonempty - cards);
}

#[test]
fn numeric_timing_changes_need_a_use_and_simple_expression() {
    let file = pair(
        "queue.rs",
        "const DEDUP_SECS: u64 = 15;",
        "const DEDUP_SECS: u64 = 2 * 60;\nif now - t < DEDUP_SECS {}\nconst COOL_DOWN_SECS: i64 = 10;",
    );
    let items = observations::summarize(&[file]);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].title, "去重时间从 15 秒改为 2 分钟");
    assert_eq!(items[0].sources[1].line, Some(2));
    for text in [
        "const DEDUP_SECS: u64 = 60;\n// now - DEDUP_SECS",
        "const DEDUP_SECS: u64 = get_limit();\nif t < DEDUP_SECS {}",
        "const DEDUP_SECS: u64 = 60;\n#[cfg(test)]\nif t < DEDUP_SECS {}",
        "const DEDUP_SECS: u64 = 10 / 2;\nif t < DEDUP_SECS {}",
        "/*\nconst DEDUP_SECS: u64 = 60;\nif t < DEDUP_SECS {}\n*/",
        "const DEDUP_SECS: u64 = 60;\nlet label = 0; // t < DEDUP_SECS",
        "const DEDUP_SECS: u64 = 60;\n#[test]\nfn example() {\nif t < DEDUP_SECS {}\n}",
        "let s = r#\"\nconst DEDUP_SECS: u64 = 60;\nif t < DEDUP_SECS {}\n\"#;",
        "const API_KEY_TTL_SECS: i64 = 60;\nif t < API_KEY_TTL_SECS {}",
        "const TTL_SECS: u64 = 60;\nlet x = probe::<TTL_SECS>();",
        "const TTL_SECS: u64 = 60;\nmacro_rules! unused { () => { t < TTL_SECS }; }",
        "const TTL_SECS: u64 = 60;\n#[cfg(any(test, doc))] mod tests { fn sample() { if t < TTL_SECS {} } }",
        "const TTL_SECS: u64 = 60;\nfn example() { const TTL_SECS: u64 = 1; if t < TTL_SECS {} }",
        "const TTL_SECS: u64 = 60;\nfn example() { if t < other::TTL_SECS {} }",
        "const TTL_SECS: u64 = 60;\nfn example() { if other::TTL_SECS > t {} }",
        "#[cfg(windows)] const TTL_SECS: u64 = 60;\n#[cfg(unix)] const TTL_SECS: u64 = 1;\nfn example() { if t < TTL_SECS {} }",
    ] {
        // A real test declaration can still be listed in a manual preview.
        let items = observations::summarize(&[pair("queue.rs", "", text)]);
        assert!(items.iter().all(|i| i.kind == Kind::Test), "{text}: {items:?}");
    }
}

#[test]
fn only_removing_an_explicit_publish_block_from_the_same_package_is_a_decision() {
    let old = r#"{"name":"confidential","private":true}"#;
    for new in [r#"{"name":"confidential","private":false}"#, r#"{"name":"confidential"}"#] {
        let items = observations::summarize(&[pair("apps/lib/package.json", old, new)]);
        assert_eq!(items[0].kind, Kind::Publish);
        assert!(!serde_json::to_string(&items).unwrap().contains("confidential"));
    }
    for new in [
        "",
        "{}",
        old,
        "{",
        r#"{"name":"replaced"}"#,
        r#"{"name":"confidential","private":null}"#,
        r#"{"name":"confidential","private":"false"}"#,
    ] {
        assert!(observations::summarize(&[pair("package.json", old, new)]).is_empty());
    }
    let current = "[package]\nname = 'example'\nversion = '0.2.1'\n";
    let disabled = format!("{current}publish = false\n");
    for flag in ["", "publish = true"] {
        let v = observations::summarize(&[pair("Cargo.toml", &disabled, &format!("{current}{flag}"))]);
        assert_eq!(v[0].kind, Kind::Publish);
    }
    for flag in ["publish.workspace = true", "publish = false", "publish = ['internal']"] {
        assert!(observations::summarize(&[pair("Cargo.toml", &disabled, &format!("{current}{flag}"))]).is_empty());
    }
    assert!(observations::summarize(&[pair("Cargo.toml", &disabled, "[package]\nname='example'")]).is_empty());
}

#[test]
fn the_six_item_card_retains_an_action_when_other_topics_compete() {
    let mut items =
        observations::summarize(&[pair("package.json", r#"{"name":"app","private":true,"scripts":{"test":"old"}}"#, r#"{"name":"app"}"#)]);
    let mut extra = items[0].clone();
    for kind in [Kind::Display, Kind::Action, Kind::ReadingFilter, Kind::Visibility, Kind::Rename, Kind::Timing, Kind::Dependency] {
        extra.kind = kind;
        items.push(extra.clone());
    }
    let review = compare(&ChangeSet::default(), None, items);
    assert_eq!(review.page.items.len(), 6);
    for urgent in [Kind::Publish, Kind::Script] {
        assert!(review.page.items.iter().any(|i| i.kind == urgent));
    }
}

#[test]
fn distinguish_app_version_from_dependency_versions_and_publication() {
    let items = observations::summarize(&[pair("package.json", r#"{"name":"app","version":"0.1.0"}"#, r#"{"name":"app","version":"0.2.0"}"#)]);
    assert_eq!(items[0].kind, Kind::Version);
    assert!(items[0].title.contains("从 0.1.0 改为 0.2.0"));
    assert!(items[0].check.contains("0.2.0"));
    assert!(!items[0].title.contains("发布"));
}

#[test]
fn manifest_reports_dependencies_and_script_entries_without_commands_or_secrets() {
    let file = pair(
        "package.json",
        r#"{"dependencies":{"vue":"^2.7","keep":"1","legacy":"0"}}"#,
        r#"{"dependencies":{"vue":"^3.5","keep":"1","pinia":"2","sk-test":"3"},"scripts":{"dev":"do-not-expose"}}"#,
    );
    let items = observations::summarize(&[file]);
    let json = serde_json::to_string(&items).unwrap();
    assert_eq!(items.len(), 4);
    assert_eq!(items.iter().filter(|i| i.kind == Kind::Dependency).count(), 3);
    let script = items.iter().find(|i| i.kind == Kind::Script).unwrap();
    assert!(script.title.contains("dev"));
    assert!(json.contains("pinia") && json.contains("legacy") && json.contains("^2.7 → ^3.5"));
    assert!(!json.contains("keep") && !json.contains("do-not-expose") && !json.contains("sk-test"));
    let file = pair("Cargo.toml", "[dependencies]\nabc = \"1\"\n", "[dependencies]\nabc = { version = \"2\", features = [\"time\"] }\n");
    assert!(observations::summarize(&[file])[0].title.contains("1 → 2"));
}

#[test]
fn script_comparisons_do_not_collapse_argument_content_or_publish_commands() {
    let file = pair("apps/web/package.json", r#"{"scripts":{"test":"node run 'a  b'"}}"#, r#"{"scripts":{"test":"node run 'a b'"}}"#);
    let items = observations::summarize(&[file]);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].kind, Kind::Script);
    assert!(!serde_json::to_string(&items).unwrap().contains("node run"));
}

#[test]
fn an_escaped_script_key_must_not_point_to_an_unrelated_dependency() {
    let file = pair(
        "package.json",
        r#"{"dependencies":{"test":"1.0.0"},"scripts":{"test":"old"}}"#,
        r#"{
            "dependencies": {
                "test": "1.0.0"
            },
            "scripts": {
                "\u0074est": "new"
            }
        }"#,
    );
    let items = observations::summarize(&[file]);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].kind, Kind::Script);
    assert!(matches!(items[0].sources[0].line, Some(6) | None));
}

#[test]
fn a_new_switch_is_evidence_but_a_filename_or_lockfile_alone_is_not() {
    let files = [
        pair("src/Settings.vue", "", r#"<label><input type="checkbox" /><span>显示行号</span></label>"#),
        pair("src/Cargo.lock", "old", "new"),
        pair("package.json", "{}", "invalid JSON"),
    ];
    let items = observations::summarize(&files);
    assert_eq!(items.len(), 1);
    assert!(items[0].title.contains("显示行号"));
    assert_eq!(items[0].sources[0].line, Some(1));
    assert!(!items[0].check.is_empty());
}

#[test]
fn an_unexplained_toggle_does_not_become_a_circular_instruction() {
    let files = [
        pair("Prefs.vue", "", r#"<label><input type="checkbox"><span>高级模式</span></label>"#),
        pair("Docs.vue", "", r#"<label><input type="checkbox"><span>单独显示学习内容</span></label>"#),
    ];
    assert!(observations::summarize(&files).is_empty());
}

#[test]
fn renamed_buttons_need_a_unique_identity_and_ignore_reordering() {
    let old = r#"<button @click="save">保存</button><button id='cancel'>取消</button>"#;
    let new = r#"<button id='cancel'>取消</button><button @click="save">保存到草稿</button>"#;
    let found = observations::summarize(&[pair("Editor.vue", old, new)]);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].kind, Kind::Rename);
    assert_eq!(found[0].title, "「保存」按钮改叫「保存到草稿」");
    assert!(!found[0].check.contains("save"));
    for invalid in [
        r#"<button @click="save">存档</button><button @click="save">提交</button>"#,
        r#"<button @click="save">{{ title }}</button>"#,
        r#"<button @click="reset">重置</button>"#,
        r#"<button id='cancel'>取消</button><button @click="save">保存</button>"#,
    ] {
        assert!(observations::summarize(&[pair("Editor.vue", old, invalid)]).is_empty());
    }
}

#[test]
fn test_declarations_have_a_reproducible_check_but_never_claim_a_result() {
    let files = [
        pair("src/lib.rs", "", "#[test]\nfn missing_file_is_handled() {}\n#[test]\n#[ignore]\nfn dont_run() {}"),
        pair("tests/app.test.js", "", "test('保存后仍能打开草稿', () => {})\ntest('sk-test', () => {})"),
    ];
    let items = observations::summarize(&files);
    assert_eq!(items.len(), 2);
    assert!(items[0].check.contains("cargo test missing_file_is_handled"));
    assert!(items[1].check.contains("保存后仍能打开草稿"));
    let json = serde_json::to_string(&items).unwrap();
    assert!(!json.contains("dont_run") && !json.contains("已通过") && !json.contains("sk-test"));
}

#[test]
fn a_rust_scenario_needs_a_live_assertion_in_the_same_test() {
    for body in [
        "// assert_ne!(fingerprint(a), fingerprint(b));\n",
        "/* assert_ne!(fingerprint(a), fingerprint(b)); */",
        r##"let _ = r#"assert_ne!(fingerprint(a), fingerprint(b));"#;"##,
        r#"assert!(true, "assert_ne!(fingerprint(a), fingerprint(b))");"#,
        "let _ = fingerprint(a); assert_ne!(1, 2);",
        "fn helper() { assert_ne!(fingerprint(a), fingerprint(b)); }",
        "quote! { assert_ne!(fingerprint(a), fingerprint(b)); }",
        "let _ = (); } fn other() { assert_ne!(fingerprint(a), fingerprint(b));",
    ] {
        let text = format!("#[test]\nfn sessions_are_separate() {{ {body} }}");
        let found = observations::summarize(&[pair("app.rs", "", &text)]);
        assert!(found.iter().all(|i| !i.kind.automatic()), "{body}: {found:?}");
    }
}

#[test]
fn stream_checks_report_the_observed_case_without_claiming_a_fix() {
    let code = r##"#[cfg(test)]
mod checks {
    #[tokio::test]
    async fn multiple_lines_in_one_chunk() {
        let payload = "data: first\ndata: sk-test\n";
        let records = decode_lines(payload).await;
        assert_eq!(records.len(), 2);
    }
    #[test]
    fn utf8_split_across_chunks() {
        let bytes = "中文".as_bytes();
        let parts = [&bytes[..1], &bytes[1..]];
        let output = decode_stream(parts);
        assert_eq!(output, "中文");
    }
}"##;
    let found = observations::summarize(&[pair("reader.rs", "", code)]);
    assert_eq!(found.len(), 1);
    let item = &found[0];
    assert!(item.kind.automatic() && item.title.contains("流式"));
    assert!(item.impact.contains("字符") && item.check.contains("多行"));
    let encoded = serde_json::to_string(item).unwrap();
    assert!(encoded.contains("multiple_lines_in_one_chunk"));
    assert!(encoded.contains("utf8_split_across_chunks"));
    for forbidden in ["sk-test", "data:", "已修复", "已通过", "assert_eq!", "decode_stream"] {
        assert!(!encoded.contains(forbidden));
    }
    assert!(observations::summarize(&[pair("reader.rs", code, &format!("\n{code}"))]).is_empty());
}

#[test]
fn disabled_quoted_and_unrelated_tests_are_quiet() {
    let code = r#"#[test]
fn multiple_lines_in_one_chunk() {
    let records = decode_lines("data: a\ndata: b\n");
    assert_eq!(records.len(), 2);
}"#;
    for text in [
        format!("/*\n{code}\n*/"),
        format!("const EXAMPLE: &str = r###\"\n{code}\n\"###;"),
        format!("macro_rules! example {{ () => {{\n{code}\n}}; }}"),
        format!("#[ignore]\n{code}"),
        format!("#[cfg_attr(test, ignore)]\n{code}"),
        format!("#[should_panic]\n{code}"),
        format!("#[cfg(not(test))]\nmod disabled {{ {code} }}"),
        format!("mod a {{ {code} }} mod b {{ {code} }}"),
        code.replace("records.len()", "unrelated.len()"),
        code.replace("records.len()", "1"),
        code.replace("records.len(), 2", "records.len(), 0"),
        code.replace("assert_eq!", "// assert_eq!"),
        code.replace("assert_eq!", "let mut records = vec![1,2]; assert_eq!"),
        code.replace(r"data: a\ndata: b\n", "single"),
        code.replace(r#""data: a\ndata: b\n")"#, r#""single").expect("bad\ninput")"#),
        code.replace("decode_lines", "fake_lines_without_input").replace(r#""data: a\ndata: b\n""#, ""),
    ] {
        let items = observations::summarize(&[pair("reader.rs", "", &text)]);
        assert!(items.iter().all(|i| !i.kind.automatic()), "{text}");
    }
}

#[test]
fn split_evidence_needs_two_matching_halves_and_a_bound_output() {
    let code = r#"#[test]
fn split_utf8_chunks() {
    let bytes = "例子".as_bytes();
    let other = "样例".as_bytes();
    let left = bytes[..1].to_vec();
    let right = bytes[1..].to_vec();
    let text = parse_stream([left, right]);
    assert_eq!(text, "例子");
}"#;
    let observed = |new: &str| observations::summarize(&[pair("input.rs", "", new)]);
    let valid = observed(code);
    assert_eq!(valid[0].kind, Kind::Stream);
    assert_eq!(valid[0].sources[0].line, Some(2));
    assert!(valid[0].title.contains("字符") && !valid[0].title.contains("多行"));
    let dynamic = code
        .replace(
            "let bytes = \"例子\".as_bytes();",
            "let raw = \"前缀例子\"; let bytes = raw.as_bytes(); let at = raw.find('例').unwrap(); let cut = at + 1;",
        )
        .replace("..1", "..cut")
        .replace("1..", "cut..");
    assert_eq!(observed(&dynamic)[0].kind, Kind::Stream);
    for fake in [
        code.replace("bytes[1..]", "other[1..]"),
        code.replace("bytes[1..]", "bytes[2..]"),
        code.replace("[left, right]", "[left, left]"),
        code.replace("assert_eq!(text", "assert_eq!(other"),
        code.replace("parse_stream", "debug"),
        code.replace("例子", "abc").replace("text, \"abc\"", "text, \"中文\""),
        code.replace("..1", "..3").replace("1..", "3.."),
        code.replace("..1", "..8").replace("1..", "8.."),
        dynamic.replace("at + 1", "at + 3"),
        dynamic.replace("find('例')", "find('无')"),
        dynamic.replace("let right =", "let cut = 8; let right ="),
    ] {
        assert!(observed(&fake).iter().all(|i| !i.kind.automatic()), "{fake}");
    }
    let duplicate = format!("// fn split_utf8_chunks() {{}}\n{code}");
    assert_eq!(observed(&duplicate)[0].sources[0].line, None);
}

#[test]
fn unrelated_byte_slices_and_negated_error_checks_do_not_prove_a_scenario() {
    let bodies = [
        r#"#[test]
            fn utf8_split_across_chunks() {
                let bytes = "别的输入".as_bytes();
                let part = &bytes[1..];
                let result = decode_stream("无关");
                assert_eq!(result, "无关");
            }"#,
        r#"#[test]
            fn malformed_json() { assert!(!load("sample").is_err()); }"#,
        r#"#[test]
            fn save_rejects_different_project() { assert!(save().is_ok() || other().is_err()); }"#,
    ];
    for code in bodies {
        let items = observations::summarize(&[pair("reader.rs", "", code)]);
        assert!(items.iter().all(|i| !i.kind.automatic()), "{code}");
    }
}

#[tokio::test]
async fn git_snapshot_groups_script_and_stream_checks_once_without_executing_either() {
    use crate::workunit::git;
    use std::fs;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let repo = root.to_str().unwrap().trim_start_matches(r"\\?\");
    // Only this test's scratch checkout has a commit. Never run user hooks.
    for args in [
        &["init", "--quiet", "--template="][..],
        &["add", "--", "package.json"],
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "core.hooksPath=.git/no-hooks",
            "-c",
            "commit.gpgSign=false",
            "commit",
            "--quiet",
            "-m",
            "fixture",
        ],
    ] {
        if args[0] == "add" {
            fs::write(root.join("package.json"), r#"{"scripts":{"test":"old"}}"#).unwrap();
        }
        let result = git::git_command(repo, args).output().await.unwrap();
        assert!(result.status.success(), "{:?}", String::from_utf8_lossy(&result.stderr));
    }
    fs::write(root.join("package.json"), r#"{"scripts":{"test":"echo sk-private > not-run","local-name":"only-local"}}"#).unwrap();
    fs::write(
        root.join("reader.rs"),
        r#"#[test]
fn one_chunk_many_lines() {
    let messages = parse_lines("data: hello\ndata: world\n");
    assert_eq!(messages.len(), 2);
}"#,
    )
    .unwrap();
    let changes = git::collect_linked(repo).await;
    assert_eq!(changes.scope, ChangeScope::WorktreeAtTurnEnd);
    assert!(changes.base_ref.is_some());
    let review = inspect(repo, &changes, None, false).await.unwrap();
    assert_eq!(review.page.items.iter().map(|item| item.kind).collect::<Vec<_>>(), [Kind::Stream, Kind::Script]);
    let json = serde_json::to_string(&review).unwrap();
    for forbidden in ["sk-private", "local-name", "only-local", "echo ", "data: hello"] {
        assert!(!json.contains(forbidden));
    }
    let prior = WorkUnit {
        executions: Vec::new(),
        id: "wu_first".into(),
        project_id: "project".into(),
        session_id: "session".into(),
        agent: String::new(),
        goal: String::new(),
        mode: Default::default(),
        start_at: 10,
        active_since: None,
        end_at: 20,
        events: vec![],
        change_set: ChangeSet { review: Some(serde_json::from_str(&json).unwrap()), ..changes.clone() },
        tests: vec![],
    };
    let repeated = inspect(repo, &changes, Some(&prior), false).await.unwrap();
    assert_eq!(repeated.page.compared_to, Some(20));
    assert!(repeated.page.items.is_empty());
    // Explicit previews remain independent of the automatic deduplication window.
    let preview = inspect(repo, &changes, None, true).await.unwrap();
    assert_eq!(preview.page, review.page);
    assert!(!root.join("not-run").exists());
}

#[test]
fn comparison_is_stable_across_line_moves_and_the_display_limit_but_resets_at_a_new_base() {
    let changes = ChangeSet { base_ref: Some("a".repeat(40)), scope: ChangeScope::WorktreeAtTurnEnd, ..Default::default() };
    let mut items = (0..8)
        .map(|i| Item {
            kind: Kind::Toggle,
            title: format!("选项 {i}"),
            impact: "影响".into(),
            check: "验证".into(),
            sources: vec![Source { path: "src/Settings.vue".into(), line: Some(1), detail: "开关".into() }],
        })
        .collect::<Vec<_>>();
    let initial = compare(&changes, None, items.clone());
    assert_eq!(initial.page.items.len(), 6);
    assert_eq!(initial.seen.len(), 8);
    let previous = WorkUnit {
        executions: Vec::new(),
        id: "first".into(),
        project_id: "repo".into(),
        session_id: "session".into(),
        agent: String::new(),
        goal: String::new(),
        mode: Default::default(),
        start_at: 10,
        active_since: None,
        end_at: 20,
        events: vec![],
        change_set: ChangeSet { review: Some(initial), ..changes.clone() },
        tests: vec![],
    };
    items[0].sources[0].line = Some(200);
    items.reverse();
    let repeated = compare(&changes, Some(&previous), items.clone());
    assert_eq!(repeated.page.compared_to, Some(20));
    assert!(repeated.page.items.is_empty());
    assert_eq!(repeated.seen.len(), 8);
    items[0].title = "新选项".into();
    items.push(items[0].clone());
    assert_eq!(compare(&changes, Some(&previous), items.clone()).page.items, [items[0].clone()]);
    let new_base = ChangeSet { base_ref: Some("b".repeat(40)), ..changes };
    let fresh = compare(&new_base, Some(&previous), items);
    assert!(fresh.page.compared_to.is_none());
    assert_eq!(fresh.page.items.len(), 6);
}

#[test]
fn comments_script_literals_and_disabled_reveal_are_not_achievements() {
    for template in [
        r#"<!-- <label><input type="checkbox"/>显示隐藏按钮</label> -->"#,
        r#"<script>let example = '<label><input type="checkbox">显示按钮</label>'</script>"#,
        r#"<button disabled>看看答案</button>正确答案 {{ explanation }} {{ source }}"#,
        r#"<button>看看答案</button><!-- 正确答案 --> {{ explanation }} {{ source }}"#,
    ] {
        assert!(observations::summarize(&[pair("Quiz.vue", "", template)]).is_empty(), "{template}");
    }
    let content = r#"<template><label><input type = "checkbox"><span>显示菜单</span></label>
      <button v-if="n > 0" @click="go">看看答案</button>
      <div>正确答案 {{ explanation }} {{ source }}</div></template>"#;
    let items = observations::summarize(&[pair("Quiz.vue", "", content)]);
    assert_eq!(items.iter().map(|i| i.kind).collect::<Vec<_>>(), [Kind::Toggle, Kind::Action]);
}

#[test]
fn template_rename_requires_stable_identity_across_markup() {
    let before = r#"<template><button @click = "save">保存</button></template>"#;
    let after = r#"<template><button @click="save"><span>保存草稿</span></button></template>"#;
    let items = observations::summarize(&[pair("notes.vue", before, after)]);
    assert_eq!(items[0].title, "「保存」按钮改叫「保存草稿」");
}

#[test]
fn workflow_reports_operations_from_steps_not_script_text_or_labels() {
    let flow = |row: &str| format!("on: push\njobs:\n  test:\n    runs-on: ubuntu-latest\n    steps:\n      - {row}\n");
    let path = ".github/workflows/check.yml";
    let selected = |old: &str, new: &str| {
        let card = actions::change(&pair(path, old, new))?;
        verified_step(&card.title).map(|g| g.0)
    };
    for (row, title) in [
        ("run: npm test", "自动测试"),
        ("run: cargo build --release", "构建步骤"),
        ("uses: actions/upload-artifact@v4\n        with:\n          path: files", "产物上传"),
        ("run: tsc --noEmit", "类型检查"),
        ("name: private\n        run: node --check out.js", "脚本语法检查"),
    ] {
        let yaml = flow(row);
        assert!(selected("", &yaml).unwrap().contains(title));
        assert!(selected(&yaml, &yaml).is_none());
    }
    let f = flow("name: 检查构建\n        run: echo not-a-build");
    assert!(actions::change(&pair(path, "", &f)).is_some());
    assert!(selected("", &f).is_none());
    let build = flow("name: 构建\n        run: npm run build");
    let renamed = build.replace("构建", "新名称");
    assert!(selected(&build, &renamed).is_none());
    assert!(selected("on: [", &build).is_none());
    assert!(selected("", &format!("jobs: []\n{build}")).is_none());
    for row in [
        "run: |\n          echo '- name: 新增构建'\n          echo 'run: npm run build'",
        "name: 运行检查\n        if: false\n        run: npm test",
        "name: 运行检查\n        if: ${{ false }}\n        run: npm test",
        "run: npm test && echo ready",
        "run: echo npm test",
        "run: npm test --help",
        "uses: another/upload-artifact@v4",
        "uses: actions/upload-artifact@v4\n        run: cargo test",
        "name: 测试步骤",
        "run: | \n          # npm test",
    ] {
        assert!(selected("", &flow(row)).is_none(), "{row}");
    }
    let aliases = flow("run: *alias");
    assert!(selected("", &format!("command: &alias cargo test\n{aliases}")).is_none());
    assert!(selected("", &format!("deep: {}1{}\n{build}", "[".repeat(64), "]".repeat(64))).is_none());
    assert!(selected("", &format!("{build}---\n{build}")).is_none());
}
