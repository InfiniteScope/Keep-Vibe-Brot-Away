//! Exercise the desktop projection from isolated checkouts, without a user
//! profile, a running webview, a configured model or any project commands.
use super::*;

pub(super) async fn checkout(files: &[(&str, &str)]) -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap().to_str().unwrap().trim_start_matches(r"\\?\").to_owned();
    assert!(workunit::git::git_command(&path, &["init", "--quiet", "--template="]).status().await.unwrap().success());
    for (name, body) in files {
        let file = dir.path().join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, body).unwrap();
    }
    (dir, path)
}

pub(super) async fn read(s: &mut CognitionSnapshot, path: &str) -> Value {
    if s.update_inventory(path, false).await {
        s.changed(NOW);
    }
    assert!(!s.project.timeline.incomplete);
    let mut view = s.handoff(Period::Checkpoint, true, true, NOW);
    orientation::attach(&mut view, Some(history::Pending::read(path).await)).await;
    view
}

pub(super) async fn first_read(files: &[(&str, &str)]) -> Value {
    let (_dir, path) = checkout(files).await;
    let view = read(&mut CognitionSnapshot::new(KEY, vec![], vec![]), &path).await;
    assert_eq!(view["acknowledgedVersion"], Value::Null);
    assert_eq!(view["changes"], json!([]));
    assert_eq!(view["passed"], json!([]));
    view
}

fn workflows(view: &Value) -> Vec<&Value> {
    view["capabilities"].as_array().unwrap().iter().filter(|c| c["id"].as_str().unwrap().starts_with("flow-")).collect()
}

async fn expect_workflow(doc: &str, path: &str, code: &str, terms: [&str; 3]) {
    let view = first_read(&[("README.md", doc), (path, code)]).await;
    let rows = workflows(&view);
    assert_eq!(rows.len(), 1, "{doc}: {rows:?}");
    let row = rows[0];
    for (field, token) in ["input", "output", "boundary"].into_iter().zip(terms) {
        assert!(row[field].as_str().unwrap().contains(token), "{field} lacks {token}: {row}");
    }
    let evidence = row["evidence"].as_array().unwrap();
    assert!(evidence.iter().any(|e| e["kind"] == "document" && e["path"] == "README.md" && e["line"] == 5));
    assert!(evidence.iter().any(|e| e["path"] == path && e["line"] == 1));
}

#[tokio::test]
async fn map_reader_sees_the_input_track_expected_output_and_supported_range() {
    let doc = "# 山径图册\n\n按行程整理徒步记录。\n## 功能\n- **绘制路线**：导入 GPX 轨迹，生成路线图。仅支持单日行程。";
    expect_workflow(doc, "src/Map.vue", "<button @click=\"draw\">绘制路线</button>", ["GPX", "路线图", "单日"]).await;
}

#[tokio::test]
async fn caption_converter_exposes_both_formats_and_the_encoding_limit() {
    let doc = concat!(
        "# Soundstage\n\nPrepare captions for a screening.\n## Workflows\n",
        "- **Convert captions**: Read an SRT transcript and write a WebVTT file. Only UTF-8 is supported."
    );
    expect_workflow(doc, "cli.py", "commands.add_parser('convert-captions')", ["SRT", "WebVTT", "UTF-8"]).await;
}

#[tokio::test]
async fn a_matching_button_cannot_promote_archived_plans_or_support_notes() {
    let view = first_read(&[
        ("docs/proposal.md", "# 发货方案\n> 状态：历史资料，已废弃。\n## 功能\n- **自动调拨**：选中订单，生成跨仓调拨单。"),
        ("docs/billing.md", "---\nstatus: archived\n---\n## Features\n- **Refund invoices**: Select an invoice and issue a refund."),
        ("docs/guide.md", "# 排查手册\n## 故障排查\n**库存为空时**，请检查「当前库房」。"),
        ("docs/roadmap.md", "# Roadmap\n## Features\n- **Schedule pickup**: Select a time and book a driver."),
        (
            "src/App.vue",
            "<button>自动调拨</button>\n<button>Refund invoices</button>\n<button>当前库房</button>\n<button>Schedule pickup</button>",
        ),
    ])
    .await;
    assert!(workflows(&view).is_empty(), "{:?}", workflows(&view));
    assert_eq!(view["decisions"], json!([]));
}

#[tokio::test]
async fn a_quoted_setting_is_not_the_implementation_of_an_action() {
    let view = first_read(&[
        ("README.md", "# 访客簿\n\n## 功能\n- **导出名单**：选择日期，生成访客清单。日期格式由「地区设置」决定。"),
        ("src/Settings.vue", "<button @click=\"configure\">地区设置</button>"),
    ])
    .await;
    let rows = workflows(&view);
    assert_eq!(rows.len(), 1);
    assert!(rows[0]["evidence"].as_array().unwrap().iter().all(|e| e["kind"] == "document"), "{}", rows[0]);
}

#[tokio::test]
async fn empty_projects_have_no_invented_actions_or_issues() {
    let empty = first_read(&[]).await;
    assert_eq!(empty["capabilities"], json!([]));
    assert_eq!(empty["pending"], json!([]));
}

#[tokio::test]
async fn refreshing_an_older_inventory_keeps_the_readers_position_and_decision() {
    let (_dir, path) = checkout(&[]).await;
    let mut old = baseline::scan(&path).await.unwrap();
    let mut retired = Capability { id: "flow-00112233445566778899".into(), name: "自动调拨".into(), ..Default::default() };
    retired.cite("document", "docs/proposal.md", Some(3), "Past draft");
    old.include(retired);
    let mut s = CognitionSnapshot::new(KEY, vec![], vec![]);
    apply(&mut s, old, NOW - 100);
    let choice = Entry { capability_id: None, reason: "防止重复发货".into(), ..entry(Kind::Decision, "调拨单须人工复核") };
    s.decide(choice, NOW - 90).unwrap();
    let point = s.point(NOW - 80);
    s.acknowledge(&VecDeque::from([point.clone()]), point.version, NOW - 70).unwrap();
    let saved = tempfile::tempdir().unwrap();
    storage::persist(saved.path(), &s, None).unwrap();
    let mut restarted = store::restore(saved.path(), KEY).unwrap().unwrap();
    let view = read(&mut restarted, &path).await;
    assert!(workflows(&view).is_empty());
    assert_eq!(view["acknowledgedVersion"], point.version);
    assert_eq!(view["acknowledgedAt"], NOW - 70);
    assert_eq!(view["decisions"][0]["reason"], "防止重复发货");
    assert_eq!(restarted.project.timeline.acknowledged, Some(point));
    assert_eq!(read(&mut restarted, &path).await["version"], view["version"]);
}

#[tokio::test]
async fn recent_change_and_reason_come_from_the_commit_not_a_button_in_the_same_file() {
    let doc = "# Shift planner\n\n## Workflows\n- **Export shifts**: Select a week and generate a CSV file.";
    let button = r#"<button @click="save">Export shifts</button>"#;
    let (dir, path) = checkout(&[("README.md", doc), ("src/App.vue", button)]).await;
    let fix = "fix(clock): display UTC to avoid timezone drift";
    for (clock, subject) in [("local", "chore: import planner"), ("UTC", fix)] {
        fs::write(dir.path().join("src/App.vue"), format!("{button}\n<time>{clock}</time>")).unwrap();
        for args in [&["add", "-f", "--", "README.md", "src/App.vue"][..], &["commit", "-qm", subject]] {
            let result = workunit::git::git_command(
                &path,
                &[
                    "-c",
                    "user.name=Example",
                    "-c",
                    "user.email=test@example.invalid",
                    "-c",
                    "commit.gpgSign=false",
                    "-c",
                    "core.hooksPath=.git/no-hooks",
                ],
            )
            .args(args)
            .output()
            .await
            .unwrap();
            assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
        }
    }
    let view = read(&mut CognitionSnapshot::new(KEY, vec![], vec![]), &path).await;
    assert_eq!(workflows(&view)[0]["name"], "Export shifts");
    let guide = &view["reading"];
    let recent = guide["recent"].as_str().unwrap();
    assert!(recent.contains("clock") && recent.contains("修复") && recent.contains("UTC") && !recent.contains("Export shifts"), "{recent}");
    assert_eq!(guide["rationale"]["source"], "commit");
    assert_eq!(guide["rationale"]["text"], fix);
    assert_eq!(guide["rationale"]["commit"], view["head"]);
    assert_eq!(view["decisions"], json!([]));
}

#[tokio::test]
async fn returning_reader_sees_the_two_documented_outcomes_and_no_net_change_after_restore() {
    let doc = |format: &str| format!("# River\n\n水位变化记录。\n## 功能\n- **导出水位**：选择日期，生成 {format} 文件。仅支持单日数据。");
    let (dir, path) = checkout(&[("README.md", &doc("CSV"))]).await;
    let mut s = CognitionSnapshot::new(KEY, vec![], vec![]);
    let first = read(&mut s, &path).await;
    assert!(first["next"].as_str().unwrap().contains("CSV"));
    let point = s.point(NOW);
    s.acknowledge(&VecDeque::from([point.clone()]), point.version, NOW + 1).unwrap();
    let saved = tempfile::tempdir().unwrap();
    storage::persist(saved.path(), &s, None).unwrap();
    let mut s = store::restore(saved.path(), KEY).unwrap().unwrap();
    fs::write(dir.path().join("README.md"), doc("ZIP")).unwrap();
    let view = read(&mut s, &path).await;
    let net = view["reading"]["net"].as_str().unwrap();
    assert!(net.contains("导出水位") && net.contains("CSV") && net.contains("ZIP"), "{net}");
    assert!(view["next"].as_str().unwrap().contains("ZIP"));
    assert_eq!(view["changes"][0]["kind"], "changed");
    assert_eq!(view["acknowledgedVersion"], point.version);
    fs::write(dir.path().join("README.md"), doc("CSV")).unwrap();
    let restored = read(&mut s, &path).await;
    assert_eq!(restored["changes"], json!([]));
    assert_eq!(restored["reading"]["net"], "");

    // A previous desktop build stored only hashes. Upgrading does not count
    // as an edit, and a later change cannot recreate the old output.
    let mut legacy = serde_json::to_value(&point).unwrap();
    for summary in legacy["capabilities"].as_object_mut().unwrap().values_mut() {
        summary.as_object_mut().unwrap().remove("workflow");
    }
    s.project.timeline.acknowledged = Some(serde_json::from_value(legacy).unwrap());
    assert_eq!(read(&mut s, &path).await["changes"], json!([]));
    fs::write(dir.path().join("README.md"), doc("ZIP")).unwrap();
    let old = read(&mut s, &path).await;
    assert!(old["changes"].as_array().unwrap().iter().any(|c| c["kind"] == "review" && c["detail"].as_str().unwrap().contains("无法还原")));
    assert!(!old["reading"]["net"].as_str().unwrap().contains("CSV"));
}
