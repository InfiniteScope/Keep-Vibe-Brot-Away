//! Small independent repositories. Use the normal candidate filter and
//! projection without invoking a package manager or running project scripts.
use super::*;

#[test]
fn user_actions_have_local_evidence_and_stable_identifiers() {
    let report = |intro: &str| {
        let doc = format!("# Garden\n{intro}\n## 功能\n1. **导出账单。** 点击「导出报表」，生成当月文件。\n2. **导入明细。** 仅支持本地文件。");
        inspect(&[
            ("README.md", &doc),
            ("src/Billing.vue", "<template>\n<button @click=\"save\">导出报表</button>\n</template>"),
            ("tests/bill.test.ts", "test('导出账单',()=>{});"),
            ("examples/main.vue", "<button>导入明细</button>"),
        ])
    };
    let one = report("接收本地记录。");
    let export = one.capabilities.values().find(|c| c.name == "导出账单").unwrap();
    assert!(export.id.starts_with("flow-"));
    assert!(export.evidence.iter().any(|e| e.kind == "implementation" && e.line == Some(2)));
    assert!(export.evidence.iter().any(|e| e.kind == "test" && e.line == Some(1)));
    assert!(export.evidence.iter().any(|e| e.kind == "document" && e.line == Some(4)));
    let import = one.capabilities.values().find(|c| c.name == "导入明细").unwrap();
    assert!(import.evidence.iter().all(|e| e.kind == "document"));
    assert!(import.boundary.contains("仅支持本地文件"));
    assert!(report("新增一行。\n接收本地记录。").capabilities.contains_key(&export.id));
}

#[test]
fn english_workflows_distinguish_routes_cli_and_unimplemented_plans() {
    let report = inspect(&[
        (
            "README.md",
            "# Archive\n\n## Features\n- **Export records**: Write a file.\n- **List collections**: Inspect saved records.\n- **Erase account**: Not yet supported.\n- **Read credentials**: Bearer private123",
        ),
        ("server.py", "@app.get('/export-records')\ndef export_records(): pass"),
        ("cli.py", "commands.add_parser('list-collections')"),
    ]);
    for (name, path) in [("Export records", "server.py"), ("List collections", "cli.py")] {
        let c = report.capabilities.values().find(|c| c.name == name).unwrap();
        assert!(c.evidence.iter().any(|e| e.kind == "implementation" && e.path == path));
    }
    assert_eq!(report.capabilities.keys().filter(|id| id.starts_with("flow-")).count(), 2);
    assert!(!serde_json::to_string(&report).unwrap().contains("private123"));
}

fn inspect(data: &[(&str, &str)]) -> Inventory {
    let (paths, omitted) = candidates(data.iter().map(|(path, _)| path.as_bytes()));
    let (report, _) =
        load(paths, omitted, |path, limit| data.iter().find(|(p, text)| *p == path && text.len() <= limit).map(|(_, text)| text.to_string()));
    for cap in report.capabilities.values() {
        assert!(!cap.evidence.is_empty());
        assert!(cap.evidence.iter().all(|e| report.files.contains_key(&e.path)));
    }
    report
}

#[test]
fn a_handbook_is_not_the_program_it_describes() {
    let report = inspect(&[
        (
            "README.md",
            "# River Atlas\n\nA field guide for public waterways.\n\n~~~text\nInput: API credentials\nOutput: binaries\n~~~\nLimitations: Only surveyed rivers\n",
        ),
        ("examples/package.json", r#"{"scripts":{"build":"vite build","test":"jest"}}"#),
        ("examples/main.go", "package main\nfunc main() {}"),
    ]);
    assert_eq!(report.capabilities.keys().join(","), "overview");
    let cap = &report.capabilities["overview"];
    assert_eq!(cap.boundary, "Only surveyed rivers");
    assert!(!cap.input.contains("credentials"));
    assert!(!cap.output.contains("binaries"));
    assert!(cap.evidence.iter().all(|c| c.kind == "document"));
}

#[test]
fn node_packages_with_noop_scripts_do_not_claim_build_or_test_entries() {
    let report = inspect(&[("package.json", r#"{"name":"lake-data","scripts":{"test":"echo tests skipped","build":"exit 0"}}"#)]);
    assert!(!report.capabilities.contains_key("test"), "{:?}", report.capabilities.keys());
    assert!(!report.capabilities.contains_key("build"));
    let active = inspect(&[("package.json", r#"{"scripts":{"test":"echo preparing && node --test","build":"tsc"}}"#)]);
    assert_eq!(active.capabilities.keys().join(","), "build,test");
    assert!(active.capabilities.values().flat_map(|c| &c.evidence).all(|e| e.kind == "manifest"));
}

#[test]
fn node_bin_declarations_cannot_borrow_documentation_or_unrelated_modules() {
    let check = |manifest| {
        inspect(&[
            ("package.json", manifest),
            ("README.md", "# Trail data\n\nprocess.argv is an array of arguments."),
            ("src/cli.js", "#!/usr/bin/env node\nprocess.argv.slice(2)"),
        ])
    };
    for manifest in [r#"{"bin":"README.md"}"#, r#"{"bin":{"trail":"./missing.js"}}"#] {
        let report = check(manifest);
        assert!(report.capabilities["cli"].evidence.iter().all(|e| e.kind == "manifest"), "{manifest}");
    }
    let valid = check(r#"{"bin":{"trail":"./src/cli.js"}}"#);
    assert!(valid.capabilities["cli"].evidence.iter().any(|e| e.kind == "implementation" && e.path == "src/cli.js"));
}

#[test]
fn python_console_scripts_stay_within_the_declaring_package() {
    let target = "tools/pyproject.toml";
    let script = "[project]\nname='trail'\n[project.scripts]\ntrail='routes.cli:run'\n";
    let sample = |code| inspect(&[(target, script), ("tools/src/routes/cli.py", code), ("src/routes/cli.py", "def run(): pass")]);
    let missing = sample("class Routes:\n    def run(self): pass\n");
    assert!(missing.capabilities["cli"].evidence.iter().all(|e| e.kind == "manifest"));
    let found = sample("def run():\n    return 0");
    assert!(found.capabilities["cli"].evidence.iter().any(|e| e.path == "tools/src/routes/cli.py" && e.line == Some(1)));
}

#[test]
fn cargo_declared_binary_does_not_enable_an_unrelated_automatic_target() {
    let manifest = "[package]\nname='tide'\nautobins=false\n[[bin]]\nname='scan'\npath='tools/scan.rs'\n";
    let main = "fn main() { let _ = std::env::args(); }";
    let missing = inspect(&[("Cargo.toml", manifest), ("src/main.rs", main)]);
    assert!(missing.capabilities["cli"].evidence.iter().all(|e| e.kind == "manifest"));
    let available = inspect(&[("Cargo.toml", manifest), ("src/main.rs", main), ("tools/scan.rs", main)]);
    let paths = available.capabilities["cli"].evidence.iter().filter(|c| c.kind == "implementation").map(|e| e.path.as_str()).collect_vec();
    assert_eq!(paths, ["tools/scan.rs"]);
}

#[test]
fn go_test_helpers_and_setup_are_not_test_cases() {
    let sample = |code| inspect(&[("go.mod", "module trail\n"), ("garden_test.go", code)]);
    let setup =
        sample("package garden\nimport \"testing\"\nfunc TestMain(m *testing.M) { m.Run() }\nfunc TestingFixture() string {return \"north\"}");
    assert!(setup.capabilities.is_empty(), "{:?}", setup.capabilities.keys());
    let actual = sample("package garden\nimport \"testing\"\nfunc TestNorth(t *testing.T) {t.Log(\"north\")}");
    let cap = &actual.capabilities["test"];
    assert_eq!(cap.evidence[0].line, Some(3));
    assert!(cap.evidence.iter().all(|e| e.kind == "test"));
}
