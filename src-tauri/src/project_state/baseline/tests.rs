use super::*;

struct Fixture {
    _dir: tempfile::TempDir,
    path: String,
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap().to_str().unwrap().trim_start_matches(r"\\?\").to_owned();
        assert!(git::git_command(&path, &["init", "--quiet", "--template="]).status().await.unwrap().success());
        Self { _dir: dir, path }
    }
    fn write(&self, name: &str, contents: &str) {
        let target = Path::new(&self.path).join(name);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(target, contents).unwrap();
    }
    async fn commit(&self) {
        assert!(git::git_command(&self.path, &["-c", "core.autocrlf=false", "add", "--all"]).status().await.unwrap().success());
        let options = [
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
        assert!(git::git_command(&self.path, &options).status().await.unwrap().success());
    }
    async fn inspect(&self) -> Inventory {
        scan(&self.path).await.unwrap()
    }
}

#[tokio::test]
async fn an_empty_repo_needs_no_turns_and_never_executes_the_manifest() {
    let f = Fixture::new().await;
    let empty = f.inspect().await;
    assert_eq!(empty.head, None);
    assert!(empty.branch.is_some());
    assert!(empty.capabilities.is_empty());
    assert!(!empty.dirty);
    f.write("README.md", "# Paper Trail\n\nExport a notebook and its attachments.\n");
    let manifest = r#"{"name":"paper","bin":"./cli.js","scripts":{"test":"node --test","build":"echo secret-argument > SHOULD_NOT_RUN"}}"#;
    f.write("package.json", manifest);
    f.write("cli.js", "#!/usr/bin/env node\n// implementation");
    f.write("tests/example.cjs", "test('works',()=>{});");
    f.write(
        "src/main.ts",
        r##"import {createApp} from "vue";
createApp(App).mount("#app");"##,
    );
    f.write(".env", "secret-argument");
    f.write("token.js", "secret-argument");
    f.write("vendor/dependency/package.json", r#"{"scripts":{"build":"secret-argument"}}"#);
    let before = f.inspect().await;
    assert!(before.dirty);
    assert_eq!(before.name, "Paper Trail");
    assert_eq!(before.purpose, "Export a notebook and its attachments.");
    assert_eq!(before.capabilities.keys().join(","), "build,cli,overview,test,web");
    assert_eq!(before.capabilities["web"].evidence[0].line, Some(2));
    assert!(before.capabilities["test"].evidence.iter().any(|e| e.kind == "test"));
    assert_eq!(before.files.len(), 5);
    assert!(before.capabilities["cli"].evidence.iter().any(|e| e.kind == "implementation" && e.path == "cli.js"));
    let data = serde_json::to_string(&before).unwrap();
    for value in [&f.path, "secret-argument", "node --test", "SHOULD_NOT_RUN", "createApp", "token.js"] {
        assert!(!data.contains(value))
    }
    assert!(!Path::new(&f.path).join("SHOULD_NOT_RUN").exists());
    f.commit().await;
    let committed = f.inspect().await;
    assert!(!committed.dirty && committed.head.is_some());
    f.write("package.json", r#"{"name":"paper"}"#);
    let edited = f.inspect().await;
    assert!(!edited.capabilities.contains_key("build"));
    assert!(edited.capabilities.contains_key("test"));
    assert!(!edited.capabilities["test"].facets.contains_key("node"));
    f.write("package.json", manifest);
    assert_eq!(f.inspect().await, committed);
}

#[tokio::test]
async fn qq_sources_are_independent_and_a_new_destination_is_only_a_review_signal() {
    let f = Fixture::new().await;
    f.write("docs/briefings.md", include_str!("../../../../docs/briefings.md"));
    f.write("src/qq.rs", include_str!("../../briefing/qq.rs"));
    f.write("src/qq/tests/boundaries.rs", include_str!("../../briefing/qq/tests/boundaries.rs"));
    f.write("src/QqBot.vue", include_str!("../../../../src/components/QqBot.vue"));
    f.write("src/qq/onebot.rs", include_str!("../../briefing/qq/onebot.rs"));
    f.write(
        "src/send_group_msg.rs",
        r#"
// client.call("send_group_msg", params);
const EXAMPLE:&str="send_group_msg";
#[cfg(test)] mod tests { fn group() { client.call("send_group_msg", params); } }"#,
    );
    let original = f.inspect().await;
    let cap = &original.capabilities["qq-private"];
    for k in ["test", "document", "implementation"] {
        assert!(cap.evidence.iter().any(|e| e.kind == k), "{k}")
    }
    for k in ["countdown", "fullwidth", "resend", "recipient", "rebind-test", "private-doc"] {
        assert!(cap.facets.contains_key(k), "{k} {:?}", cap.facets);
    }
    assert!(!cap.facets.contains_key("group-delivery"));
    assert!(cap.evidence.iter().all(|e| original.files.contains_key(&e.path)));
    f.write("src/send_group_msg.rs", r#"async fn other() { self.call("send_group_msg", params).await; }"#);
    let changed = f.inspect().await;
    let updated = &changed.capabilities["qq-private"];
    assert!(updated.facets.contains_key("group-delivery"));
    assert!(updated.next.contains("核对"));
    f.write("src/qq/onebot.rs", "// no implementation");
    let removed = f.inspect().await;
    assert!(!removed.capabilities["qq-private"].facets.contains_key("recipient"));
}

#[tokio::test]
async fn documentation_alone_is_not_implementation_or_verified_behavior() {
    let f = Fixture::new().await;
    f.write("docs/qq.md", "## QQ 私聊\n好友可在私聊中读取简报。");
    f.write("src/qq/onebot.rs", r#"// client.call("send_private_msg", data);"#);
    f.write("src/noise.rs", r#"const EXAMPLE:&str="send_group_msg";"#);
    let inventory = f.inspect().await;
    let cap = &inventory.capabilities["qq-private"];
    assert!(cap.evidence.iter().all(|e| e.kind == "document"));
    assert!(cap.boundary.contains("尚未定位"));
    assert!(!cap.input.contains("编号"));
    assert!(!cap.output.contains("详情"));
    assert!(cap.facets.is_empty());
}

#[tokio::test]
async fn bounded_candidates_skip_links_nested_repositories_and_oversized_files() {
    let f = Fixture::new().await;
    let other = tempfile::tempdir().unwrap();
    fs::write(other.path().join("package.json"), r#"{"name":"leaked"}"#).unwrap();
    let linked = Path::new(&f.path).join("linked");
    #[cfg(windows)]
    if std::os::windows::fs::symlink_dir(other.path(), &linked).is_err() {
        assert!(
            std::process::Command::new("cmd")
                .args(["/D", "/C", "mklink", "/J"])
                .arg(&linked)
                .arg(other.path())
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(other.path(), &linked).unwrap();
    f.write("child/.git", "untrusted");
    f.write("child/main.ts", "leaked");
    f.write("README.md", &"a".repeat(PER_FILE + 1));
    f.write("package.json", r#"{"name":"trusted"}"#);
    let list = b"linked/package.json\0child/main.ts\0README.md\0package.json\0../package.json\0";
    let (inventory, files) = sample(&f.path, list).unwrap();
    assert_eq!(inventory.omitted, 3);
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, "package.json");
    assert!(!files[0].text.contains("leaked"));
    assert!(scan(Path::new(&f.path).join("child").to_str().unwrap()).await.is_err());
    let many = (0..FILES + 8).map(|i| format!("src/{i}.rs\0")).collect::<String>();
    let (inventory, files) = sample(&f.path, format!("{many}package.json\0").as_bytes()).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(inventory.omitted, FILES + 8);
}

#[tokio::test]
async fn safe_first_sentence_survives_inline_markdown_and_private_text_stays_out() {
    let f = Fixture::new().await;
    f.write("README.md", "# Local editor\n\nEdit a notebook offline. The command is `import --token abc123`.\n");
    f.write("package.json", r#"{"bin":"../outside.js","description":"Unexpected user password"}"#);
    let baseline = f.inspect().await;
    assert_eq!(baseline.purpose, "Edit a notebook offline.");
    assert!(baseline.capabilities["cli"].evidence.iter().all(|e| e.kind == "manifest"));
    let stored = serde_json::to_string(&baseline).unwrap();
    for secret in ["abc123", "outside.js", "Unexpected user password"] {
        assert!(!stored.contains(secret));
    }
    f.write("README.md", "# Local editor\n\nBearer abc123\n");
    assert!(f.inspect().await.purpose.is_empty());
}

#[tokio::test]
async fn a_second_dirty_edit_invalidates_the_evidence_even_with_identical_status() {
    let f = Fixture::new().await;
    f.write("README.md", "# Intro\n\nExport text.");
    let before = status(&f.path).await.unwrap();
    let (_, sources) = sample(&f.path, b"README.md\0").unwrap();
    verify_contents(&f.path, &sources).unwrap();
    f.write("README.md", "# Intro\n\nImport text.");
    assert_eq!(status(&f.path).await.unwrap(), before);
    assert_eq!(verify_contents(&f.path, &sources), Err(CHANGED));
}

#[test]
fn identity_hides_branch_names_and_distinguishes_detached_and_initial_states() {
    let mut i = Inventory::default();
    identify(&mut i, b"# branch.oid (initial)\0# branch.head first-branch\0").unwrap();
    assert!(i.head.is_none() && !i.dirty);
    let first = i.branch.clone().unwrap();
    assert!(!first.contains("first-branch"));
    let head = "a".repeat(40);
    identify(&mut i, format!("# branch.oid {head}\0# branch.head next-branch\0? path\0").as_bytes()).unwrap();
    assert_ne!(i.branch, Some(first));
    assert_eq!(i.head.as_ref(), Some(&head));
    assert!(i.dirty);
    identify(&mut i, format!("# branch.oid {head}\0# branch.head (detached)\0").as_bytes()).unwrap();
    assert_eq!(i.branch, None);
    assert!(!i.dirty);
    assert!(identify(&mut i, b"# branch.oid injected\0# branch.head branch\0").is_err());
}

#[tokio::test]
async fn portable_python_console_targets_and_explicit_io_use_bounded_local_sources() {
    let f = Fixture::new().await;
    f.write("README.md", "---\ntitle: not the project name\n---\n# Book Imprint\n\nIndex a notebook.\n\n- **输入**：本地笔记\n- **输出**：按页组织的索引\n- **限制**：只处理纯文本\n");
    f.write("pyproject.toml", "[project]\nname='imprint'\n[project.scripts]\nimprint='book.cli:main'\n");
    f.write("src/book/cli.py", "def main():\n    print('private implementation')\n");
    f.write("book_test.py", "def test_cli():\n    assert True\n");
    let i = f.inspect().await;
    assert_eq!(i.name, "Book Imprint");
    let overview = &i.capabilities["overview"];
    assert_eq!(overview.input, "本地笔记");
    assert_eq!(overview.output, "按页组织的索引");
    assert!(overview.boundary.contains("只处理纯文本"));
    assert!(i.capabilities["cli"].evidence.iter().any(|c| c.kind == "implementation" && c.path == "src/book/cli.py" && c.line == Some(1)));
    assert!(i.capabilities["test"].evidence.iter().any(|c| c.kind == "test"));
    assert!(!serde_json::to_string(&i).unwrap().contains("private implementation"));
    f.write("src/book/cli.py", "\"\"\"Usage:\ndef main():\n\"\"\"\n# def main():\n");
    let j = f.inspect().await;
    assert!(j.capabilities["cli"].evidence.iter().all(|c| c.kind == "manifest"));
}

#[tokio::test]
async fn frontend_library_requires_a_public_module_and_keeps_sample_mounts_quiet() {
    let f = Fixture::new().await;
    f.write("package.json",r#"{"name":"notebook-table","exports":{".":{"import":"./src/index.js"}},"scripts":{"test":"echo \"Error: no test specified\" && exit 1"}}"#);
    f.write("src/index.js", "/*\nimport {createApp} from 'vue';\ncreateApp(Table).mount('#app');\n*/\nexport function makeTable() {}\n");
    let i = f.inspect().await;
    assert!(!i.capabilities.contains_key("web"));
    assert!(!i.capabilities.contains_key("test"));
    assert!(i.capabilities["library"].evidence.iter().any(|c| c.kind == "implementation" && c.line == Some(5)));
    f.write("src/index.js", "// export function makeTable() {}\n");
    assert!(!f.inspect().await.capabilities.contains_key("library"));
}

#[tokio::test]
async fn rust_workspace_distinguishes_argument_processing_from_executable_files_or_examples() {
    let f = Fixture::new().await;
    f.write("Cargo.toml", "[workspace]\nmembers=['crates/indexer']\n");
    f.write("crates/indexer/Cargo.toml", "[package]\nname='indexer'\n");
    f.write("crates/indexer/src/main.rs", "fn main() { let input=std::env::args_os().nth(1); }\n");
    let i = f.inspect().await;
    let cli = &i.capabilities["cli"];
    assert!(cli.evidence.iter().any(|c| c.kind == "implementation" && c.path == "crates/indexer/src/main.rs"));
    f.write("crates/indexer/Cargo.toml", "[package]\nname='indexer'\nautobins=false\n");
    assert!(!f.inspect().await.capabilities.contains_key("cli"));
    f.write("crates/indexer/Cargo.toml", "[package]\nname='indexer'\n");
    f.write("crates/indexer/src/main.rs", "/*\ntauri::Builder::default()\n*/ fn main() { /* std::env::args() */ }");
    let quiet = f.inspect().await;
    assert!(!quiet.capabilities.contains_key("cli"));
    assert!(!quiet.capabilities.contains_key("desktop"));
}

#[tokio::test]
async fn negative_qq_examples_shell_commands_and_credential_headers_do_not_seed_capabilities() {
    let f = Fixture::new().await;
    f.write("README.md", "# Archive\n\nnpm run export --auth privatevalue\n\n只做离线归档。\n\n目前不支持 QQ 私聊。好友不能查询简报。\n");
    f.write("docs/example.md", "示例\n```md\n## QQ 私聊\n好友可在私聊中读取简报。\n```\n");
    let i = f.inspect().await;
    assert!(!i.capabilities.contains_key("qq-private"));
    assert!(!serde_json::to_string(&i).unwrap().contains("privatevalue"));
    assert_eq!(i.purpose, "只做离线归档。");
    f.write("README.md", "# Archive\n\nAuthorization: Basic QWxhZGRpbjpvcGVu\n");
    f.write("package.json", r#"{"description":"api-key: do-not-store"}"#);
    let j = f.inspect().await;
    assert!(j.purpose.is_empty());
}

#[test]
fn comments_test_only_initializers_and_non_runtime_exports_stay_out() {
    let data = [
        ("Cargo.toml", "[package]\nname='example'"),
        ("src/main.rs", "#[cfg(test)]\nfn main() {\n tauri::Builder::default();\n let input = std::env::args();\n}"),
        ("package.json", r#"{"exports":"./index.js"}"#),
        ("index.js", "export {};"),
        ("tests/test_foo.py", "\"\"\"\ndef test_example(): pass\n\"\"\""),
        ("tests/index.test.ts", "/*\ntest('sample',()=>{});\n*/"),
        ("examples/package.json", r#"{"scripts":{"test":"vitest"}}"#),
        ("__fixtures__/package.json", r#"{"bin":"cli.js"}"#),
    ];
    let (paths, omitted) = candidates(data.iter().map(|(path, _)| path.as_bytes()));
    let (i, _) = load(paths, omitted, |p, _| data.iter().find(|(path, _)| *path == p).map(|(_, text)| text.to_string()));
    assert!(i.capabilities.is_empty(), "{:?}", i.capabilities.keys());
}

#[test]
fn stated_inputs_and_outputs_are_cited_without_private_values_or_examples() {
    let content = "# Offline records\n\n> Input: example\n<!--\nInput: sample\n-->\n\nInput: local notes\nOutput: authorization: Basic privatevalue\nLimitations: No network access\n";
    let (i, _) = load(vec!["README.md"], 0, |_, _| Some(content.to_string()));
    let cap = &i.capabilities["overview"];
    assert_eq!(cap.input, "local notes");
    assert!(cap.boundary.contains("No network access"));
    assert!(cap.evidence.iter().any(|c| c.line == Some(8)));
    assert!(!serde_json::to_string(&i).unwrap().contains("privatevalue"));
}
