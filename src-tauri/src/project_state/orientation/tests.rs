use super::*;
use capability::{Capability, Inventory};

fn evidence() -> Sources {
    let mut inv = Inventory { purpose: "把录音转成带时间戳的文字。".into(), ..Default::default() };
    let mut cap = Capability { id: "overview".into(), ..Default::default() };
    cap.cite("document", "README.md", Some(3), "项目自述");
    inv.files.insert("README.md".into(), "sample".into());
    inv.include(cap);
    let history = json!({"order":["12345678"],"groups":[{"commits":[{"id":"12345678","subject":"fix(audio): keep timestamps"}]}]});
    sources::collect(&inv, &history, None).unwrap()
}

#[test]
fn each_part_of_the_analysis_must_use_the_right_evidence() {
    let rows = evidence();
    let answer = |a, b| {
        serde_json::from_value::<Answer>(json!({
            "current":{"text":"把录音变成文字","refs":[a,a]},
            "recent":{"text":"提交提到保留时间戳","refs":[b]},
            "verify":{"text":"查看一段样例的时间戳","refs":[1,2]}
        }))
        .unwrap()
    };
    assert!(!rows.input().contains("README.md"));
    let accepted = checked(answer(1, 2), &rows).unwrap();
    assert_eq!(accepted["sections"][0]["refs"][0]["origin"], "README.md:3");
    assert_eq!(accepted["sections"][0]["refs"].as_array().unwrap().len(), 1);
    assert_eq!(accepted["sections"].as_array().unwrap().len(), 3);
    for (a, b) in [(0, 2), (2, 2), (1, 1), (1, 3)] {
        assert!(checked(answer(a, b), &rows).is_err());
    }
    let mut bad = answer(1, 2);
    bad.verify.refs.clear();
    assert!(checked(bad, &rows).is_err());
    let mut bad = answer(1, 2);
    bad.verify.text = "a".repeat(256);
    assert!(checked(bad, &rows).is_err());
}

#[test]
fn document_consent_and_model_identity_are_bound_to_the_visible_input() {
    let token = |body, model, docs| fingerprint("a", 1, body, ("local", model, &None), Default::default(), docs);
    let expected = token("one", "m", true);
    assert_ne!(expected, token("one", "m", false));
    assert_ne!(expected, token("two", "m", true));
    assert_ne!(expected, token("one", "n", true));
    assert!(provider_label("openai", "", None).contains("尚未选择模型"));
    let label = provider_label("local", "tiny", Some("http://127.0.0.1:8080/private?key=forbidden"));
    assert!(label.contains("127.0.0.1:8080"));
    assert!(!label.contains("private") && !label.contains("forbidden"));
}

#[test]
fn analysis_omits_a_guessed_reason_instead_of_creating_a_decision() {
    let mut rows = evidence();
    let answer = || {
        serde_json::from_value::<Answer>(json!({
            "recent":{"text":"提交提到了保留时间戳","refs":[2]},
            "reason":{"text":"为了避免音频与字幕错位","refs":[2]},
            "verify":{"text":"核对两个时间点","refs":[2]}
        }))
        .unwrap()
    };
    let view = checked(answer(), &rows).unwrap();
    assert_eq!(view["sections"].as_array().unwrap().len(), 2);
    assert!(!view.to_string().contains("错位"));
    rows.rows[1].text.push_str(" to avoid caption drift");
    assert_eq!(checked(answer(), &rows).unwrap()["sections"][1]["kind"], "reason");
}

#[tokio::test]
async fn optional_passages_omit_both_sides_of_disputed_actions_and_refuse_changed_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.to_str().unwrap().trim_start_matches(r"\\?\");
    assert!(workunit::git::git_command(path, &["init", "--quiet", "--template="]).status().await.unwrap().success());
    fs::create_dir(root.join("docs")).unwrap();
    for (file, body) in [
        ("README.md", "# Tide\n\nRecord local tide observations.\n## Workflows\n- **Export tides**: Select a date and generate a CSV file."),
        (
            "docs/duplicate.md",
            "# Export\n\nRepeatable exports use the coastal station.\n## Workflows\n- **Export tides**: Select a date and generate a CSV file.",
        ),
        ("docs/export.md", "# Tide station\n## Workflows\n- **Export tides**: Select a date and generate a ZIP file."),
        ("docs/setup.md", "# 观测网\n\n每天午夜统一汇总观测数据。"),
        ("docs/past.md", "# 旧指南\n> 状态：历史资料，已废弃。\n\n发送私信来查看老版本统计。"),
    ] {
        fs::write(root.join(file), body).unwrap();
    }
    let inventory = baseline::scan(path).await.unwrap();
    assert!(inventory.capabilities.values().any(|c| c.facets.contains_key("conflict")));
    let basic = sources::collect(&inventory, &Value::Null, None).unwrap().input();
    let extended = sources::collect(&inventory, &Value::Null, Some(path)).unwrap().input();
    assert!(extended.contains("午夜") && !basic.contains("午夜"));
    for private in ["CSV", "ZIP", "coastal station", "老版本统计", "docs/"] {
        assert!(!extended.contains(private), "{extended}");
    }
    fs::write(root.join("docs/setup.md"), "Change in flight.").unwrap();
    assert!(matches!(sources::collect(&inventory, &Value::Null, Some(path)), Err(STALE)));
}

#[tokio::test]
async fn a_disagreement_beyond_the_display_limit_stays_out_of_optional_passages() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.to_str().unwrap().trim_start_matches(r"\\?\");
    assert!(workunit::git::git_command(path, &["init", "--quiet", "--template="]).status().await.unwrap().success());
    fs::create_dir(root.join("docs")).unwrap();
    fs::write(root.join("README.md"), "# Reports\n\nRead local field observations.").unwrap();
    for n in 0..13 {
        for format in ["CSV", "ZIP"] {
            let guide = format!(
                "# Reporter\n\nCoastal station handles report {n}.\n## Features\n- **Export report {n}**: Select dates and generate a {format} file."
            );
            fs::write(root.join(format!("docs/{n:02}-{format}.md")), guide).unwrap();
        }
    }
    fs::write(root.join("docs/other.md"), "# Observations\n\nInland stations use a separate index.").unwrap();
    let inventory = baseline::scan(path).await.unwrap();
    assert_eq!(inventory.capabilities.values().filter(|c| c.facets.contains_key("conflict")).count(), 12);
    let saved: Inventory = serde_json::from_value(json!(inventory)).unwrap();
    assert!(saved.context_valid());
    assert_eq!(saved.hidden_dispute_files.len(), 2);
    let input = sources::collect(&saved, &Value::Null, Some(path)).unwrap().input();
    assert!(input.contains("Inland stations"), "{input}");
    assert!(!contains_any(&input, &["Coastal station", "CSV", "ZIP"]), "{input}");
    let mut invalid = saved;
    invalid.hidden_dispute_files.insert("not-sampled.md".into());
    assert!(!invalid.context_valid());
}

#[tokio::test]
async fn only_opted_in_documentation_can_support_a_single_route_or_design() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.to_str().unwrap().trim_start_matches(r"\\?\");
    assert!(workunit::git::git_command(path, &["init", "--quiet", "--template="]).status().await.unwrap().success());
    fs::create_dir_all(root.join("docs/adr")).unwrap();
    fs::write(root.join("README.md"), "# Vine\n\nProcess shipments of fresh produce.").unwrap();
    fs::write(
        root.join("docs/design.md"),
        "# Delivery\n## Data flow\n~~~mermaid\nflowchart LR\nA[Orchard] -->|wrapped| B[Depot]\nA -->|damaged| C[Return]\n~~~",
    )
    .unwrap();
    let decision = "docs/adr/013-dispatch.md";
    fs::write(root.join(decision),"# Regional shipping\nStatus: Accepted\n## Decision\nGroup deliveries into vans.\n## Reason\nAvoid empty trips.\n## Cost\nSome crates wait longer.").unwrap();
    fs::write(root.join("src.ts"), "fetch('/internal_tickets')").unwrap();
    fs::write(
        root.join("server.py"),
        "from fastapi import FastAPI\napp = FastAPI()\n@app.get('/internal_tickets')\ndef list_items(): return []\n",
    )
    .unwrap();
    let inventory = baseline::scan(path).await.unwrap();
    assert!(inventory.context.routes.iter().any(|r| r.channel == "http"));
    let basic = sources::collect(&inventory, &Value::Null, None).unwrap();
    assert!(!contains_any(&basic.input(), &["Orchard", "vans", "internal_tickets"]));
    let extra = sources::collect(&inventory, &Value::Null, Some(path)).unwrap();
    assert!(!contains_any(&extra.input(), &["internal_tickets", "server.py", "docs/", "src.ts"]));
    let route = extra.rows.iter().find(|r| r.kind == Kind::Route).unwrap();
    let choice = extra.rows.iter().find(|r| r.kind == Kind::Tradeoff).unwrap();
    assert!(route.text.contains("wrapped") && route.text.contains("Depot") && !route.text.contains("damaged"));
    assert!(choice.text.contains("vans") && choice.text.contains("wait longer") && choice.origin.contains(decision));
    let answer = |ids: Vec<usize>, choice_id: usize| {
        serde_json::from_value::<Answer>(json!({
            "route":{"text":"打包后运到仓库","refs":ids},
            "tradeoff":{"text":"合并运输会让部分货物多等一会儿","refs":[choice_id]},
            "verify":{"text":"核对发运时间","refs":[1]},
        }))
        .unwrap()
    };
    let valid = checked(answer(vec![route.id], choice.id), &extra).unwrap();
    assert_eq!(valid["sections"][0]["kind"], "route");
    assert_eq!(valid["sections"][1]["kind"], "tradeoff");
    assert!(checked(answer(vec![choice.id], route.id), &extra).is_err());
    assert!(checked(answer(vec![route.id, route.id + 1], choice.id), &extra).is_err());
    fs::write(root.join(decision), "# Withdrawn").unwrap();
    assert!(matches!(sources::collect(&inventory, &Value::Null, Some(path)), Err(STALE)));
}
