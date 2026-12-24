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
async fn document_alone_and_commented_actions_do_not_confirm_an_implementation() {
    let f = Fixture::new().await;
    f.write("README.md", "# Notebook\n\n## 功能\n- **导出索引**：生成离线目录。");
    f.write("src/Index.vue", "<!-- <button>导出索引</button> -->");
    let inventory = f.inspect().await;
    let cap = inventory.capabilities.values().find(|cap| cap.name == "导出索引").unwrap();
    assert!(cap.evidence.iter().all(|c| c.kind == "document"));
    assert!(cap.boundary.is_empty());
    assert!(cap.input.is_empty());
    assert_eq!(cap.output, "生成离线目录。");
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
async fn large_samples_recheck_both_ends_and_the_middle_after_analysis() {
    let f = Fixture::new().await;
    let names = (0..65).map(|n| format!("src/item-{n:02}.ts")).collect_vec();
    for path in &names {
        f.write(path, "export const value = 1;");
    }
    let list = names.join("\0");
    let (_, sources) = sample(&f.path, list.as_bytes()).unwrap();
    assert_eq!(sources.len(), names.len());
    verify_contents(&f.path, &sources).unwrap();
    for n in [0, 31, 32, 64] {
        let file = &sources[n];
        f.write(&file.path, "export const value = 2;");
        assert_eq!(verify_contents(&f.path, &sources), Err(CHANGED), "entry {n}");
        f.write(&file.path, &file.text);
    }
    verify_contents(&f.path, &sources).unwrap();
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
async fn negative_examples_shell_commands_and_credential_headers_do_not_seed_capabilities() {
    let f = Fixture::new().await;
    f.write("README.md", "# Archive\n\nnpm run export --auth privatevalue\n\n只做离线归档。\n\n- **导出记录**：目前不支持导出记录。\n");
    f.write("docs/example.md", "示例\n```md\n- **发布档案**：可以分享本地档案。\n```\n");
    let i = f.inspect().await;
    assert!(!i.capabilities.keys().any(|id| id.starts_with("flow-")));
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

#[test]
fn a_large_view_layer_or_test_tree_cannot_starve_other_modules() {
    let mut paths = (0..FILES * 2)
        .flat_map(|n| {
            [format!("ui/screens/page{n}.vue"), format!("src/a/{n}.ts"), format!("tests/integration/{n}.ts"), format!("api/a/{n}.py")]
        })
        .collect_vec();
    let required = [
        "README.md",
        "docs/adr/001-queue.md",
        "src/z/client.ts",
        "api/z/delivery.py",
        "ui/z/Parcel.vue",
        "docs/architecture.md",
        "src/server.ts",
    ];
    paths.extend(required.iter().map(|s| s.to_string()));
    let (picked, missing) = candidates(paths.iter().map(|s| s.as_bytes()));
    assert_eq!(picked.len(), FILES);
    assert_eq!(missing + picked.len(), paths.len());
    assert!(required.iter().all(|p| picked[..24].contains(p)), "{:?}", &picked[..24]);
    let (reversed, _) = candidates(paths.iter().rev().map(|s| s.as_bytes()));
    assert_eq!(picked, reversed);
}

#[test]
fn nested_tests_leave_room_for_late_production_files_and_can_reuse_empty_slots() {
    let mut code = (0..FILES - 20).map(|n| format!("crate/src/service/m{n}.rs")).collect_vec();
    let tests = (0..FILES).map(|n| format!("crate/src/mod{n}/tests/flow.rs")).collect_vec();
    code.push("crate/src/service/zeta.rs".into());
    let (picked, _) = candidates(code.iter().chain(tests.iter()).map(|s| s.as_bytes()));
    assert!(code.iter().all(|name| picked.contains(&name.as_str())));
    assert_eq!(picked.len(), FILES);
    assert!(picked.iter().any(|p| p.contains("/tests/")));
    let (unit_only, _) = candidates(tests.iter().map(|s| s.as_bytes()));
    assert_eq!(unit_only.len(), FILES);
}

#[test]
fn embedded_markdown_stays_out_of_handoff_and_preview_without_hiding_later_facts() {
    let text = "# Flow\n~~~~markdown\n~~~text\nExample → Sink\n~~~\n- **Simulate delivery**: Forward parcels to a sandbox.\nDecision: Store test parcels.\nReason: Fast demos.\nDraft → Sink\n~~~~\n- **Track delivery**: Display the current location.\nCourier → Depot";
    let (inventory, _) = load(vec!["README.md"], 0, |_, _| Some(text.into()));
    let passages = current_passages("README.md", text);
    assert_eq!(passages.iter().map(|(n, _)| *n).collect_vec(), [11, 12], "{passages:?}");
    let actions = inventory.capabilities.values().filter(|c| c.id.starts_with("flow-")).map(|c| c.name.as_str()).collect_vec();
    assert_eq!(actions, ["Track delivery"]);
    assert!(inventory.context.choices.is_empty());
    let route = inventory.context.routes.iter().exactly_one().unwrap();
    assert_eq!(route.steps, ["Courier", "Depot"]);
    assert_eq!(route.evidence[0].line, Some(12));
}

#[test]
fn test_entry_names_cannot_exhaust_the_production_sample() {
    let production = (0..FILES - 20).map(|n| format!("src/services/order{n}.rs")).collect_vec();
    let tests = (0..FILES).map(|n| format!("tests/case{n}/index.ts")).collect_vec();
    let (picked, omitted) = candidates(tests.iter().chain(&production).map(|s| s.as_bytes()));
    assert_eq!(picked.len(), FILES);
    assert_eq!(picked.len() + omitted, production.len() + tests.len());
    assert_eq!(picked.iter().filter(|s| s.starts_with("src/")).count(), production.len());
}
