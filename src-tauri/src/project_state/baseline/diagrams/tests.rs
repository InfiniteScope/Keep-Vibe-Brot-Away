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
