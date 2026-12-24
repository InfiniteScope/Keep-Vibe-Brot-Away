use super::*;

fn read(text: &str) -> Vec<Route> {
    collect(&[Source { path: "docs/design.md".into(), text: text.into() }])
}

#[test]
fn sequence_does_not_join_unrelated_events_and_resolves_actors() {
    let data =
        read("# Parking\n~~~mermaid\nsequenceDiagram\nparticipant S as Barrier\nA->>S: ticket\nR->>S: monthly pass\nS-->>A: granted\n~~~");
    assert_eq!(data.len(), 3);
    assert_eq!(data[0].steps, ["A", "Barrier"]);
    assert_eq!(data[2].steps, ["Barrier", "A"]);
    assert_eq!(data[2].messages, ["granted"]);
}

#[test]
fn branches_never_join_two_sinks_and_contained_labels_are_scoped() {
    let routes = read(
        "# 供货\n## 处理流程\n~~~text\n订单\n  → 校验\n  ├─ 加工 → 工厂\n  └─ 配送 → 物流单\n       ├─ 物流跟踪 ← 司机定位\n       └─ 到货提醒\n~~~\n~~~text\n工厂 → 班次表\n~~~",
    );
    assert!(routes.iter().any(|r| r.steps == ["订单", "校验", "配送", "物流单", "物流跟踪"]));
    assert!(routes.iter().any(|r| r.steps == ["司机定位", "物流跟踪"]));
    assert!(routes.iter().all(|r| !r.steps.iter().any(|s| s == "班次表") || r.steps.len() == 2));
    assert!(routes.iter().all(|r| r.messages.len() + 1 == r.steps.len()));
}

#[test]
fn ambiguous_unsafe_and_archived_graphs_are_not_current_routes() {
    for doc in [
        "# Draft\n~~~mermaid\nflowchart TD\nA --> B\n~~~",
        "# 概览\n## 历史\n### 数据流\n~~~text\n取件 → 交货\n~~~",
        "# Design\n~~~mermaid\nflowchart TD\nA[Notes] --> B\nA[Bin] --> C\n~~~",
        "# Flow\n~~~python\nsecret = read() # event -> notification\n~~~",
        "# 流程\n~~~text\n凭证 → api_key=123 → 云端\n~~~",
        "# Flow\n~~~mermaid\nflowchart TD\nA --> B\n",
    ] {
        assert!(read(doc).is_empty(), "{doc}");
    }
}

#[test]
fn standalone_arrows_and_repeated_names_keep_their_source_block() {
    let data = read("# Flow\n~~~text\n入场\n↓\n验票\n↓\n座位\n~~~\n~~~text\n入场 → 验票 → 闸机\n~~~");
    assert_eq!(data.len(), 2);
    assert_eq!(data[0].steps, ["入场", "验票", "座位"]);
    assert_ne!(data[0].group, data[1].group);
}

#[test]
fn material_handoffs_keep_the_condition_and_the_payload_and_distinguish_tables() {
    let routes = read(
        "# Store\n## Returns\n| Sender | Message | Receiver | When |\n|---|---|---|---|\n| Cashier | Return note | Warehouse | sealed |\n| Cashier | Rejection | Counter | broken |\n| Warehouse | Credit | Billing | validated |\n\n| Sender | Message | Receiver | When |\n|---|---|---|---|\n| Billing | Refund | Bank | cleared |\n",
    );
    assert_eq!(routes.len(), 3, "{routes:?}");
    assert!(
        routes.iter().any(|r| r.steps == ["Cashier", "Warehouse", "Billing"] && r.messages == ["sealed · Return note", "validated · Credit"])
    );
    assert!(routes.iter().any(|r| r.steps == ["Cashier", "Counter"]));
    assert!(routes.iter().any(|r| r.steps == ["Billing", "Bank"]));
    assert!(routes.iter().all(|r| r.evidence[0].line.is_some()));
}

#[test]
fn skip_speculative_incomplete_and_example_transfers() {
    for doc in [
        "# Drafts\n| 来源 | 消息 | 接收方 |\n|---|---|---|\n| 借阅台 | 借阅记录 | 档案室 |",
        "# Borrow\n## 示例\n| 来源 | 消息 | 接收方 |\n|---|---|---|\n| 借阅台 | 借阅记录 | 档案室 |",
        "# Borrow\n| 来源 | 消息 | 接收方 |\n|---|---|---|\n| 借阅台 | 密码 | 档案室 |",
        "# Borrow\n| 来源 | 内容 | 去向 |\n|---|---|---|\n| 借阅台 |  | 馆藏资料 |",
        "# Borrow\n| 来源 | 目标 | 数据 | 状态 |\n|---|---|---|---|\n| 借阅台 | 档案室 | 借阅记录 | 计划中 |",
    ] {
        assert!(read(doc).is_empty(), "{doc}");
    }
}

#[test]
fn markdown_metadata_and_nested_fences_do_not_supply_routes() {
    let text = "\u{feff}---\n# Flow\nInternal → Editor\n---\n# Flow\n~~~~mermaid\nflowchart LR\nParcel --> Locker\n~~~~~\nPublic → Desk";
    let routes = read(text);
    assert_eq!(routes.iter().map(|r| r.steps.join(" ")).collect_vec(), ["Parcel Locker", "Public Desk"]);
    assert_eq!(routes[0].evidence[0].line, Some(8));
    assert_eq!(routes[1].evidence[0].line, Some(10));
}

#[test]
fn a_mixed_direction_line_keeps_distinct_inputs_and_one_shared_destination() {
    let routes = read("# Flow\nParcel → Depot ← Courier");
    assert_eq!(routes.len(), 2, "{routes:?}");
    assert_eq!(routes[0].steps, ["Parcel", "Depot"]);
    assert_eq!(routes[1].steps, ["Courier", "Depot"]);
    assert_eq!(routes[0].node_ids[1], routes[1].node_ids[1]);
    assert_ne!(routes[0].node_ids[0], routes[1].node_ids[0]);
    let branched = read("# Flow\n~~~text\nParcel --> Depot <-- Courier\n  ├─ Register\n  └─ Return\n~~~");
    assert_eq!(branched.len(), 4);
    for r in branched {
        assert_eq!(r.steps[1], "Depot");
        assert!(matches!(r.steps[2].as_str(), "Register" | "Return"));
    }
    for text in ["# Flow\nA <--> B", "# Flow\nA → B ↔ C"] {
        assert!(read(text).is_empty());
    }
}
