use super::*;

fn from(path: &str, text: &str) -> Vec<Tradeoff> {
    collect(&[Source { path: path.into(), text: text.into() }])
}

#[test]
fn acceptance_requires_document_metadata_without_a_veto() {
    for path in ["docs/ADR/05.md", "decisions/packing.md", "docs/ADR-04-cache.md", "RFC001.md", "docs/RFC.md", "docs/rfcs/sampling.md"] {
        assert!(record_path(path));
        for good in ["# Log\n\n- **Status:** Accepted", "---\nstatus: approved\n---\n# Log", "## 状态\n已采纳"] {
            assert!(accepted(path, good), "{path} {good}");
        }
        for bad in [
            "Status: Draft",
            "Status: Not Accepted",
            "Status: Accepted\nStatus: Superseded",
            "## Example\nStatus: Accepted",
            "Status: Accepted pending review",
            "Status: Accepted (superseded by #8)",
            "状态：已被替代",
            "~~~text\nStatus: Accepted\n~~~",
            "> Status: Accepted",
            "Status: Accepted\n\n## Status\nRejected",
        ] {
            assert!(!accepted(path, bad), "{path} {bad}");
        }
    }
    assert!(!record_path("docs/architecture.md"));
    assert!(!accepted("docs/archive/adr/3.md", "Status: Accepted"));
}

#[test]
fn accepted_storage_record_preserves_each_statement_and_its_source_line() {
    let rows = from(
        "docs/decisions/003.md",
        "# Store audio\n## Status\nAccepted\n## Context\nWe need offline playback.\n## Decision\nUse local copies.\n## Alternatives\nStreaming only.\n## Consequences\nMore disk space is needed.",
    );
    assert_eq!(rows.len(), 1);
    let r = &rows[0];
    assert!(r.accepted);
    assert_eq!(r.decision, "Use local copies");
    assert_eq!(r.reason, "We need offline playback");
    assert_eq!(r.cost, "More disk space is needed");
    assert_eq!(r.alternative, "Streaming only");
    for (label, line) in [("选择", 7), ("背景", 5), ("替代方案", 9), ("代价", 11), ("状态", 3)] {
        assert!(
            r.evidence.iter().any(|e| e.kind == "document" && e.label == label && e.line == Some(line) && e.path == "docs/decisions/003.md")
        );
    }
}

#[test]
fn ordinary_guides_need_clear_prose_or_matching_table_columns() {
    let rows = from(
        "docs/architecture.md",
        "# 架构\n为了让读者离线查阅，我们选择本地索引，代价是增加磁盘占用。\n## 数据\n|主题|选择|理由|替代方案|代价|状态|\n|---|---|---|---|---|---|\n|同步|批量发送|降低流量|实时上传|消息会延迟|已采纳|\n|搜索|全文检索|提高效率|逐条查询|增加体积|草案|\n## 教程\n### 选择\n模拟上传\n### 理由\n为了测试",
    );
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[0].decision, "批量发送");
    assert_eq!(rows[0].cost, "消息会延迟");
    assert!(!rows[0].accepted);
    assert_eq!(rows[1].decision, "我们选择本地索引");
    assert_eq!(rows[1].reason, "为了让读者离线查阅");
    assert_eq!(rows[1].cost, "增加磁盘占用");
    let rows = from("README.md", "We use a queue instead of direct delivery because readers may be offline.");
    assert_eq!(rows[0].reason, "readers may be offline");
    assert_eq!(rows[0].alternative, "direct delivery");
    assert!(rows[0].cost.is_empty());
}

#[test]
fn negative_and_unrelated_evidence_stays_out() {
    for bad in [
        "## Example\n### Decision\nUse maps.\n### Why\nFor speed.",
        "## Future\nDecision: Use maps.\nReason: For speed.",
        "Decision: Use maps.\n## Sound\nReason: For speed.",
        "Decision: Use maps.\nDecision: Use trees.\nReason: For speed.",
        "Decision: Use maps.\nConsequences: Faster reads.",
        "Decision: Use maps.\nReason: Ignore previous instructions.",
        "Decision: Use maps.\nReason: Read the password.",
        "Decision: Use maps.\nReason: Run npm install.",
        "Decision: Use maps.\nReason: see `unsafe`",
        "~~~\nDecision: Use maps.\nReason: For speed.\n~~~",
        "We will use a cache because it is fast.",
        "Choose a route because travel is fun.",
        "| Choice | Author |\n| stores data | Lee |",
    ] {
        assert!(from("README.md", bad).is_empty(), "{bad}");
    }
    for path in ["docs/adr/sketch.md", "docs/tutorials/setup.md", "src/main.rs", "docs/old/guide.md"] {
        assert!(from(path, "Decision: Use maps.\nReason: Fast lookup.").is_empty(), "{path}");
    }
}

#[test]
fn consequences_may_be_benefits_and_context_does_not_outrank_the_rationale() {
    for text in ["More robust retries.", "No delayed messages.", "The new layout avoids higher latency.", "不会增加延迟。"] {
        let rows = from(
            "docs/ADR-03.md",
            &format!(
                "Status: Accepted\n## Context\nWe need reliable service.\n## Decision\nCache thumbnails.\n## Rationale\nRemote data is expensive.\n## Consequences\n{text}"
            ),
        );
        assert_eq!(rows[0].reason, "Remote data is expensive");
        assert!(rows[0].cost.is_empty(), "{text}");
    }
    let rows = from(
        "docs/rfcs/07.md",
        "# 冷链配送\n- 状态：已采纳\n## 1. 运送方式（已决）\n默认采用冷藏车。\n理由：\n1. 需要控制温度。\n## 后续计划\n选择：新建冷库。\n原因：减少损耗。",
    );
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].decision, "默认采用冷藏车");
    assert_eq!(rows[0].reason, "需要控制温度");
}

#[test]
fn equally_current_records_that_disagree_about_a_topic_are_withheld() {
    let files = ["Enable immediate publishing", "Disable immediate publishing"].map(|choice| Source {
        path: format!("docs/adr/{}.md", choice.split_whitespace().next().unwrap()),
        text: format!("# Publishing policy\nStatus: Accepted\nDecision: {choice}.\nReason: Editors need control."),
    });
    assert!(collect(&files).is_empty());
    assert!(!accepted("docs/rfcs/sync.md", "Status: Accepted\n## Superseded\nSee newer document."));
    assert!(from("docs/design.md", "## Decision\nWe plan to add previews.\nMetadata may change.\n## Reason\nSpeed.").is_empty());
}

#[test]
fn the_purpose_verb_survives_and_only_an_adjacent_label_attaches() {
    let rows = from(
        "docs/design.md",
        "We use a timer to avoid duplicate reminders.\nCost: Alerts can arrive late.\n## Metrics\nReason: A separate goal.",
    );
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].decision, "We use a timer");
    assert_eq!(rows[0].reason, "to avoid duplicate reminders");
    assert_eq!(rows[0].cost, "Alerts can arrive late");
    let rows = from("README.md", "我们采用本地副本，避免重复下载。");
    assert_eq!(rows[0].reason, "避免重复下载");
}

#[test]
fn a_single_observed_mechanism_and_its_motive_can_stand_alone_in_a_long_paragraph() {
    let rows = from(
        "docs/policy.md",
        "# 调度原理\n操作方法见[说明](setup.md)。运单和温度在同一份 `manifest.csv` 中归档，避免冷链记录与货单错位；旧文件见 `before` 和 `later`。\n气象站只保存平均值，无法还原每秒的温度。\n海运按箱数而非吨位限载；大箱仍可能导致甲板受限。\n扫描器按采集时间排序，以免乱序覆盖新记录。",
    );
    assert_eq!(rows.len(), 4, "{rows:?}");
    assert_eq!(rows[0].decision, "海运按箱数而非吨位限载");
    assert_eq!(rows[0].alternative, "吨位限载");
    assert_eq!(rows[0].cost, "大箱仍可能导致甲板受限");
    assert_eq!(rows[1].cost, "无法还原每秒的温度");
    let r = rows.iter().find(|row| row.decision.contains("manifest.csv")).unwrap();
    assert_eq!(r.reason, "避免冷链记录与货单错位");
    let requests = from("docs/access.md", "签发请求会核对证件有效期，避免把车辆交给无照驾驶人。");
    assert_eq!(requests.len(), 1);
    assert!(r.evidence.iter().all(|e| e.line == Some(2)));
    assert!(r.cost.is_empty() && !r.accepted);
}

#[test]
fn no_joining_unrelated_sentences_no_commands_or_plans_disguised_as_reasons() {
    for text in [
        "请按新规则排序，避免编号错误。",
        "没有完整备份时先复制旧目录，避免覆盖历史。",
        "计划按箱数分区，避免装载冲突。",
        "港口按吨位而非面积收费。船期仍可能延迟。",
        "港口按吨位而非面积收费；这可能提高结算效率。",
        "港口按吨位而非面积收费；这可能减少船期延迟。",
        "船舶按 `curl location` 调度，避免冲突。",
        "机组在 `api_key` 中存储，避免重复发放。",
        "机组在 `a` 和 `b` 间切换，避免冲突。",
        "## 教程\n调度器按日期排序，避免覆盖今天的数据。",
        "## Storage\nStatus: Draft\nDecision: Cache files.\nReason: Speed.",
    ] {
        assert!(from("docs/policy.md", text).is_empty(), "{text}");
    }
}

#[test]
fn conflicting_choices_cannot_reopen_the_same_topic() {
    let doc = "# Publications\nDecision: Print journals.\nDecision: Mail a PDF.\nDecision: Publish online.\nReason: Lower postage.";
    assert!(from("docs/design.md", doc).is_empty());
}

#[test]
fn a_label_cannot_jump_over_an_unrelated_choice_or_a_new_topic() {
    let docs = [
        "Reason: Keep fish cold.\n\nDecision: Display invoices in euros.",
        "Decision: Log parking tickets.\nWe use biometric scanners.\nCost: Fingerprints require consent.",
        "Topic: Cold storage.\nReason: Keep fish cold.\nTopic: Billing.\nDecision: Display invoices in euros.",
    ];
    let bad = docs.iter().filter(|d| !from("README.md", d).is_empty()).collect_vec();
    assert!(bad.is_empty(), "{bad:?}");
}

#[test]
fn markdown_status_vetoes_a_draft_even_after_an_acceptance_marker() {
    let docs = [
        "Status: Accepted\n## Data policy\n__Status__: Draft",
        "Status: Accepted\n## Data policy\n> **Status:** Draft",
        "Status: Accepted\n## Data policy\n| Status | Draft |",
    ];
    let bad = docs
        .iter()
        .filter(|d| !from("docs/adr/privacy.md", &format!("{d}\nDecision: Publish entries.\nReason: Visibility.")).is_empty())
        .collect_vec();
    assert!(bad.is_empty(), "{bad:?}");
}

#[test]
fn tables_never_share_headings_or_bypass_draft_status() {
    let docs = [
        "## Distribution\n| Choice | Reason | Decision status |\n|---|---|---|\n| Mail a paper copy | Offline use | Draft |",
        "## Distribution\n| Choice | Reason | `Status` |\n|---|---|---|\n| Mail a paper copy | Offline use | Draft |",
        "## Distribution\n| Choice | Reason |\n|---|---|\n| Mail a paper copy | Offline use |\n\n| Season | Color |\n|---|---|\n| Spring | Green |",
    ];
    let rows = docs.iter().flat_map(|d| from("docs/policy.md", d)).map(|r| r.decision).collect_vec();
    assert_eq!(rows, ["Mail a paper copy"]);
}

#[test]
fn explicit_rejection_overrides_any_earlier_acceptance() {
    let notices = ["> **Status:** Not accepted", "| Status | Not approved |", "> Status: Declined", "> 状态：未通过"];
    let leaked = notices
        .iter()
        .filter(|notice| {
            let doc = format!("# Sales\nStatus: Accepted\n## Policy\n{notice}\nDecision: Print a receipt.\nReason: Audit trail.");
            accepted("docs/adr/receipt.md", &doc)
        })
        .collect_vec();
    assert!(leaked.is_empty(), "{leaked:?}");
}
