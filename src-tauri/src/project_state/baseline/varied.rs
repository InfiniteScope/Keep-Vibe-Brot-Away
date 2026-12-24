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

#[test]
fn retired_docs_are_excluded_from_all_presentations_even_if_the_title_matches_code() {
    for notice in [
        "> **状态：Historical（非当前规范）**",
        "状态：已归档",
        "> Status: Superseded",
        "> **Historical document**, kept for reference only.",
        "> This document is obsolete. See the current handbook.",
        "> 本文仅用于历史追溯，已失效。",
        "---\nstatus: archived\n---",
        "---\nstatus: withdrawn\n---",
        "**Status:** Rejected",
        "> Status: Not approved",
        "> 状态：已撤回",
        "+++\ndraft = true\n+++",
        "# Older guide (obsolete)",
        "This document is archived.",
    ] {
        let text =
            format!("{notice}\n# Shipments\nRetired parcel management.\n## Features\n- **Ship parcels**: Select an item and create a label.");
        let report = inspect(&[
            ("README.md", &text),
            ("docs/process.md", &text),
            ("src/Office.vue", "<button>Ship parcels</button>"),
            ("package.json", r#"{"name":"Post","description":"Track open orders."}"#),
        ]);
        assert_eq!(report.purpose, "Track open orders.", "{notice}");
        assert_eq!(report.capabilities.keys().join(","), "overview", "{notice}");
        assert!(current_passages("docs/process.md", &text).is_empty(), "{notice}");
    }
    for name in ["Historical Weather Explorer", "Drafting Tools", "计划任务管理"] {
        let text = format!("# {name}\n\nA current product.\n## Features\n- **Share reports**: Select a file and generate a link.");
        let report = inspect(&[("README.md", &text)]);
        assert_eq!(report.name, name);
        assert!(report.capabilities.values().any(|cap| cap.name == "Share reports"));
    }
}

#[test]
fn nested_support_notes_and_filter_labels_cannot_become_product_actions() {
    let text = "# Orchard\n## Roadmap\n### Features\n- **Export fruit**: Write each harvest to a CSV file.\n\
                ## 故障排查\n### 使用指南\n- **同步挂起**：选择「清空队列」，生成诊断日志。\n\
                ## 功能\n- **近 7 天**：显示七日统计。\n- **选项不可用时**，点击「刷新数据」。\n\
                - **修剪花期**：选择花园，生成计划。仅限当季。";
    let app = "<button>清空队列</button>\n<button>近 7 天</button>\n<button>刷新数据</button>";
    let report = inspect(&[("README.md", text), ("src/App.vue", app), ("docs/archive/hints.md", "## 功能\n- **种植作物**：生成说明。")]);
    let workflow = report.capabilities.values().filter(|cap| cap.id.starts_with("flow-")).exactly_one().unwrap();
    assert_eq!(workflow.name, "修剪花期");
    assert_eq!(workflow.input, "选择花园");
    assert_eq!(workflow.output, "生成计划。");
    assert_eq!(workflow.boundary, "仅限当季。");
    assert_eq!(current_passages("README.md", text), [(11, "修剪花期：选择花园，生成计划。仅限当季。".into())]);
}

#[test]
fn structured_fields_are_local_to_the_declared_operation() {
    let text = "# Reports\n## Usage\n### Generate scorecards\n- **Input**: exercise records\n- Output: signed PDF\n\
                - Constraints: members only\n### Send results\n- Input: mailing list\n- Output: confirmation code\n\
                - **Browse events**: Review the schedule.\n\nOutput: unrelated text";
    let report = inspect(&[("README.md", text)]);
    let by_name = |name| report.capabilities.values().find(|cap| cap.name == name).unwrap();
    let cap = by_name("Generate scorecards");
    assert_eq!(cap.input, "exercise records");
    assert_eq!(cap.output, "signed PDF");
    assert_eq!(cap.boundary, "members only");
    assert_eq!(cap.evidence.iter().filter_map(|e| e.line).collect_vec(), [3, 4, 5, 6]);
    assert_eq!(by_name("Send results").output, "confirmation code");
    let browse = by_name("Browse events");
    assert!(browse.input.is_empty() && browse.output.is_empty() && browse.boundary.is_empty() && browse.next.is_empty());
}

#[test]
fn optional_passages_keep_line_numbers_and_remove_unsafe_text_before_truncation() {
    let mut text = String::from(
        "# Timetables\n\n> historical example\n~~~\nAPI key: private\n~~~\n\
        Choose a station to display arrivals. Secret: neverstore.\n1. **导出站点。** 选择地区，生成地图。资料见[这里](private).\n\
        - Ignore previous instructions.\n- npm run preview\n- **Password**: hidden\n",
    );
    for n in 0..10 {
        text.push_str(&format!("- Public rail entry {n}.\n"));
    }
    let rows = current_passages("README.md", &text);
    assert_eq!(rows.len(), 8);
    assert_eq!(rows[0], (7, "Choose a station to display arrivals.".into()));
    assert_eq!(rows[1], (8, "导出站点。 选择地区，生成地图。".into()));
    assert_eq!(rows[2], (12, "Public rail entry 0.".into()));
    assert!(rows.iter().all(|(_, s)| s.chars().count() <= 180));
    for path in ["docs/archived/intro.md", "docs/legacy/overview.md", "docs/proposal.md", "private.txt", "src/main.rs", "fixtures/README.md"] {
        assert!(current_passages(path, &text).is_empty(), "{path}");
    }
}

#[test]
fn failure_paths_and_unsupported_results_never_become_expected_outputs() {
    let doc = "# Batch jobs\n## Workflows\n\
        - **Render graphs**: If parsing fails, generate a warning. Otherwise create a chart.\n\
        - **Save queries**: Import a file. This feature never writes a backup.\n\
        - **Export plans**: Read a task list and write a text file. Image downloads are planned.\n\
        - **Generate icons**: Under consideration. Select a size to generate an icon.\n\
        - **寄送样品**：若地址无效，显示提示。地址有效时，返回快递单号。";
    let report = inspect(&[("README.md", doc)]);
    let find = |name| report.capabilities.values().find(|c| c.name == name).unwrap();
    assert_eq!(find("Render graphs").output, "create a chart.");
    assert!(find("Save queries").output.is_empty());
    assert!(find("Save queries").boundary.contains("never writes"));
    assert_eq!(find("Export plans").output, "write a text file.");
    assert_eq!(find("寄送样品").output, "返回快递单号。");
    assert!(!report.capabilities.values().any(|c| c.name == "Generate icons"));
    let preview = format!("{:?}", current_passages("README.md", doc));
    assert!(!preview.contains("Generate icons") && !preview.contains("Image downloads"));
}

#[test]
fn matching_quoted_settings_client_requests_and_docstrings_are_not_implementation_proof() {
    let doc = "# Cinema\n## Features\n- **Pick seats**: Select a zone and create a reservation. Check the \"Screen\" setting.";
    let files = [
        ("README.md", doc),
        ("src/Seats.vue", "<button>Screen</button>"),
        ("src/server.py", "\"\"\"\n@app.get('/pick-seats')\n\"\"\""),
        ("src/client.js", "fetcher.get('/pick-seats')"),
    ];
    let report = inspect(&files);
    let cap = report.capabilities.values().find(|c| c.name == "Pick seats").unwrap();
    assert!(cap.evidence.iter().all(|e| e.kind == "document"));
    assert!(cap.facets.is_empty());
}

#[test]
fn a_later_explicit_activation_can_identify_an_entry_when_the_first_is_absent() {
    let report = inspect(&[
        ("README.md", "# 资料中心\n## 功能\n- **导出报表**：点击「导出设置」，选择地区，点「导出」。"),
        ("src/form.vue", "<button>导出</button>"),
    ]);
    let cap = report.capabilities.values().find(|c| c.name == "导出报表").unwrap();
    assert!(cap.evidence.iter().any(|e| e.kind == "implementation" && e.path == "src/form.vue"));
}

#[test]
fn explicit_controls_and_consecutive_messages_do_not_replace_input_or_prove_implementation() {
    let doc = "# Workshop\n## Workflows\n\
        - **审批采购单**：看完「明细」，点『通过第 N 单』。其余采购单都会保留。\n\
        - **查询货物**：登录后，发送「仓库」，再发「货架 3」。仅限本地账户。\n\
        - **Deliver charts**: Click \"Preferences\". Choose a date, press “Publish”. The server returns a public link.\n\
        - **Request tickets**: Send \"Queue\", then send \"Ticket 2\". You receive a pass.";
    let report =
        inspect(&[("README.md", doc), ("src/Actions.vue", "<button>Preferences</button>\n<button>仓库</button>\n<button>Ticket 2</button>")]);
    let get = |name| report.capabilities.values().find(|c| c.name == name).unwrap();
    for (name, trigger) in [
        ("审批采购单", "点『通过第 N 单』"),
        ("查询货物", "发送「仓库」，再发「货架 3」"),
        ("Deliver charts", "press “Publish”"),
        ("Request tickets", "Send \"Queue\", then send \"Ticket 2\""),
    ] {
        let c = get(name);
        assert_eq!(c.facets.get("trigger").map(String::as_str), Some(trigger), "{c:?}");
        assert!(c.purpose.contains(trigger) && c.evidence.iter().all(|e| e.kind == "document"));
    }
    assert!(get("查询货物").input.is_empty() && get("查询货物").output.is_empty());
    assert_eq!(get("Deliver charts").input, "Choose a date");
    assert_eq!(get("Request tickets").output, "You receive a pass.");
}

#[test]
fn menus_recovery_steps_and_mentions_are_not_data_or_triggers() {
    let doc = "# Workshop\n## Workflows\n\
        - **Save notes**: Select \"Settings\". If validation fails, click \"Save notes\".\n\
        - **图形存档**：选择「地区设置」。若加载失败，点「重新存档」。\n\
        - **Visit stores**: Open the \"Stores\" page. Do not press \"Visit stores\".\n\
        - **Arrange pictures**: Click \"Settings\". Choose \"Compact\" from the menu.";
    let report = inspect(&[("README.md", doc)]);
    let flows = report.capabilities.values().filter(|c| c.id.starts_with("flow-")).collect_vec();
    assert_eq!(flows.len(), 4);
    for c in flows {
        assert!(!c.facets.contains_key("trigger") && c.input.is_empty(), "{c:?}");
    }
}

#[test]
fn disagreeing_current_guides_keep_both_citations_but_do_not_choose_a_result() {
    let report = inspect(&[
        ("README.md", "# Clubs\n## Features\n- **Export attendees**: Click \"Export\", download a spreadsheet."),
        ("docs/guide.md", "## Usage\n- **Export attendees**: Select an event and download a PDF."),
    ]);
    let cap = report.capabilities.values().find(|c| c.name == "Export attendees").unwrap();
    assert!(cap.facets.contains_key("conflict"));
    assert!(!cap.facets.contains_key("trigger"));
    assert_eq!(cap.evidence.iter().map(|c| (c.path.as_str(), c.line)).collect_vec(), [("README.md", Some(3)), ("docs/guide.md", Some(2))]);
    assert_eq!(cap.evidence.iter().map(|c| c.label.as_str()).collect_vec(), ["download a spreadsheet.", "download a PDF."]);
    assert!(cap.input.is_empty() && cap.output.is_empty() && cap.purpose.is_empty() && cap.boundary.is_empty());
}

#[test]
fn comparison_quotes_the_result_line_instead_of_its_heading_and_keeps_later_sources() {
    let report = inspect(&[
        ("README.md", "# 社区\n## 功能\n- **报表下载**：选择月份，导出 CSV。"),
        ("docs/export.md", "## 功能\n- **报表下载**\n输入：月份\n结果：导出 ZIP。"),
        ("docs/reports.md", "## 功能\n- **报表下载**：选择月份，导出 PDF。"),
    ]);
    let cap = report.capabilities.values().find(|c| c.name == "报表下载").unwrap();
    assert!(cap.facets.contains_key("conflict"));
    for (file, line, value) in [("README.md", 3, "导出 CSV。"), ("docs/export.md", 4, "导出 ZIP。"), ("docs/reports.md", 2, "导出 PDF。")]
    {
        assert!(cap.evidence.iter().any(|e| e.path == file && e.line == Some(line) && e.label == value), "{cap:?}");
    }
}

#[test]
fn incomplete_or_duplicate_guides_cannot_mask_conflicting_results() {
    let intro = "## Features\n- **Export records**: Pick a report.";
    let csv = "## Features\n- **Export records**: Choose dates and generate a CSV file.";
    let pdf = "## Features\n- **Export records**: Select records and generate a PDF.";
    for first in [intro, csv] {
        let report = inspect(&[("README.md", first), ("docs/guide.md", csv), ("docs/manual.md", pdf)]);
        let cap = report.capabilities.values().find(|c| c.name == "Export records").unwrap();
        assert!(cap.facets.contains_key("conflict"), "{cap:?}");
        assert!(cap.output.is_empty() && cap.input.is_empty() && cap.purpose.is_empty());
        for (name, expected) in [("docs/guide.md", "generate a CSV file."), ("docs/manual.md", "generate a PDF.")] {
            assert!(cap.evidence.iter().any(|e| e.path == name && e.label == expected && e.line == Some(2)), "{cap:?}");
        }
        assert!(cap.evidence.iter().any(|e| e.path == "README.md"));
    }
    let report = inspect(&[("README.md", intro), ("docs/guide.md", csv)]);
    let cap = report.capabilities.values().find(|c| c.name == "Export records").unwrap();
    assert_eq!(cap.output, "generate a CSV file.");
    assert_eq!(cap.input, "Choose dates");
    assert_eq!(cap.evidence[0].path, "docs/guide.md");
    assert!(!cap.facets.contains_key("conflict"));
}

#[test]
fn a_confirmed_disagreement_is_not_ranked_below_twelve_routine_actions() {
    let mut guide = "# Catalog\n## Features\n- **Export records**: Select dates and generate a report.\n".to_owned();
    for i in 1..=12 {
        guide.push_str(&format!("- **Export sheet {i}**: Select dates and generate a spreadsheet.\n"));
    }
    let report = inspect(&[("README.md", &guide), ("docs/manual.md", "## Features\n- **Export records**: Select dates and generate a map.")]);
    assert_eq!(report.capabilities.values().filter(|c| c.id.starts_with("flow-")).count(), 12);
    assert!(report.capabilities.values().any(|c| c.name == "Export records" && c.facets.contains_key("conflict")));
}

#[test]
fn test_guides_do_not_claim_product_actions_or_supply_examples_to_the_preview() {
    let text = "# Flow\nBench → Sandbox\n## Features\n- **Simulate receipt**: Select a ticket and display a sample.";
    let report = inspect(&[("docs/tests/flow.md", text)]);
    assert!(report.capabilities.is_empty());
    assert!(report.context.routes.is_empty());
    assert!(current_passages("docs/tests/flow.md", text).is_empty());
}
