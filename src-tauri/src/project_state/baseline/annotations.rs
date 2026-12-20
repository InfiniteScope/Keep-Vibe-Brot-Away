//! Put a short, traceable explanation beside a diagram node. A label alone
//! never joins two diagrams or creates a dependency. Only a documented,
//! exact command name can annotate a source-code pair.
use super::*;

struct Subject<'a> {
    name: &'a str,
    document: Option<&'a str>,
    terms: Vec<&'a str>,
}

fn explicit_name(s: &str) -> bool {
    s.len() >= 4 && (s.contains(['.', '_']) || s.chars().skip(1).any(|c| c.is_ascii_uppercase()) && s.chars().any(|c| c.is_ascii_lowercase()))
}

fn terms(label: &str) -> Vec<&str> {
    let whole = label.trim_end_matches("[]");
    let words = label.split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '.' | '-')).filter(|s| explicit_name(s));
    std::iter::once(whole).filter(|s| s.chars().count() >= 3).chain(words).unique().take(6).collect()
}

fn mentions(body: &str, term: &str) -> bool {
    let id = |c: char| c.is_ascii_alphanumeric() || c == '_';
    body.match_indices(term).any(|(i, _)| {
        let rest = &body[i + term.len()..];
        !((term.starts_with(id) && body[..i].ends_with(id))
            || (term.ends_with(id) && (rest.starts_with(id) || rest.strip_prefix('.').is_some_and(|s| s.starts_with(id)))))
    })
}

fn prose(sentence: &str) -> Option<String> {
    let mut text = String::new();
    let mut inline = false;
    for part in sentence.split('\x60') {
        if inline {
            let name = part.strip_suffix("[]").unwrap_or(part);
            if name.is_empty()
                || name.len() > 64
                || !name.starts_with(char::is_alphabetic)
                || !name.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '-'))
            {
                return None;
            }
            text.push_str(part);
        } else {
            text.push_str(part);
        }
        inline = !inline;
    }
    if !inline
        || !(6..=96).contains(&text.chars().count())
        || text.contains(['→', '←', '↓', ';', '；'])
        || text.ends_with([':', '：'])
        || tradeoffs::instruction(&text.to_ascii_lowercase())
    {
        return None;
    }
    tradeoffs::clean(&text.replace("[]", ""))?;
    Some(text.replace("**", ""))
}

pub(super) fn collect(files: &[Source], routes: &[Route]) -> Vec<Note> {
    let mut subjects = vec![];
    let mut named = BTreeMap::new();
    for r in routes {
        if r.channel == "diagram" {
            for (name, id) in r.steps.iter().zip(&r.node_ids) {
                let key = (&r.evidence[0].path, name);
                let node = Some((r.group, *id));
                let seen = named.entry(key).or_insert(node);
                if *seen != node {
                    *seen = None;
                }
            }
        } else if let Some(id) = r.title.strip_prefix("invoke(").and_then(|s| s.strip_suffix(')'))
            && explicit_name(id)
        {
            subjects.push(Subject { name: &r.title, document: None, terms: vec![id] });
        }
    }
    // When several nodes in one document have the same label, a glossary
    // sentence with no diagram identifier cannot choose between them.
    for ((path, name), node) in named {
        if node.is_some() {
            subjects.push(Subject { name, document: Some(path), terms: terms(name) });
        }
    }
    let subjects = subjects.into_iter().unique_by(|s| (s.document, s.name)).take(96).collect_vec();
    let mut items = BTreeMap::new();
    if subjects.is_empty() {
        return vec![];
    }
    for file in files.iter().filter(|f| !tradeoffs::record_path(&f.path) && documents::current(&f.path, &f.text)) {
        let scope = subjects.iter().filter(|s| s.document.is_none_or(|p| p == file.path)).collect_vec();
        if scope.is_empty() {
            continue;
        }
        let mut glossary = false;
        let mut previous = 0;
        for (n, section, raw) in documents::sections(&file.text) {
            if n != previous + 1 {
                glossary = false;
            }
            previous = n;
            if section == documents::Section::Ignore || raw.starts_with(['#', '!', '[']) {
                continue;
            }
            let mut remember = |key: &Subject, body: &str, rank: u8| {
                let index = (key.name.to_string(), key.document.unwrap_or_default().to_string());
                let quality = (rank, body.chars().count());
                if items.get(&index).is_some_and(|(old, _)| *old <= quality) {
                    return;
                }
                let source = Citation { kind: "document".into(), path: file.path.clone(), line: Some(n), label: body.into() };
                items.insert(index, (quality, Note { subject: key.name.into(), source }));
            };
            if raw.starts_with('|') {
                let mut fields = raw.trim_matches('|').split('|').map(str::trim);
                let (Some(key), Some(value), None) = (fields.next(), fields.next(), fields.next()) else {
                    glossary = false;
                    continue;
                };
                if matches!(
                    value.to_ascii_lowercase().as_str(),
                    "语义"
                        | "说明"
                        | "含义"
                        | "定义"
                        | "职责"
                        | "用途"
                        | "作用"
                        | "description"
                        | "role"
                        | "meaning"
                        | "responsibility"
                        | "purpose"
                ) {
                    glossary = true;
                } else if glossary && let Some(body) = prose(value) {
                    for s in &scope {
                        if s.terms.contains(&key.trim_matches('\x60')) {
                            remember(s, &body, 0);
                        }
                    }
                }
                continue;
            }
            glossary = false;
            for sentence in claims::sentences(documents::item(raw).unwrap_or(raw)) {
                if !scope.iter().any(|s| s.terms.iter().any(|t| sentence.contains(t))) {
                    continue;
                }
                let Some(body) = prose(sentence) else { continue };
                let lower = body.to_ascii_lowercase();
                if !contains_any(
                    &lower,
                    &[
                        "接收",
                        "读取",
                        "生成",
                        "发送",
                        "写入",
                        "记录",
                        "保存",
                        "处理",
                        "聚合",
                        "保留",
                        "包含",
                        "存储",
                        "返回",
                        "核对",
                        "负责",
                        "选择",
                        "提供",
                        "代表",
                        "用于",
                        "更新",
                        "交给",
                        "转为",
                        "转换",
                        "输出",
                        "重建",
                        "确认",
                        " is ",
                        " receives ",
                        " converts ",
                        " reads ",
                        " sends ",
                        " records ",
                        " stores ",
                        " writes ",
                        " returns ",
                        " generates ",
                        " creates ",
                        " produces ",
                    ],
                ) {
                    continue;
                }
                for s in &scope {
                    if let Some(term) = s.terms.iter().find(|t| mentions(&body, t)) {
                        // A field in an enumeration does not describe its owner.
                        if *term != s.name
                            && let Some((before, after)) = body.split_once(term)
                            && before.trim_end().ends_with(['、', ','])
                            && ["、", ",", "和", "与", "and "].iter().any(|p| after.trim_start().starts_with(p))
                        {
                            continue;
                        }
                        // An exact subject or its documented name beats a passing mention.
                        remember(
                            s,
                            &body,
                            if body.starts_with(term) {
                                1
                            } else if *term == s.name
                                || body.split_once(term).is_some_and(|(_, tail)| {
                                    ["生成", "写入", "返回", "转换", "发送", "交给", "进入", "sends ", "returns ", "writes "]
                                        .iter()
                                        .any(|v| tail.trim().starts_with(v))
                                })
                            {
                                2
                            } else {
                                3
                            },
                        );
                    }
                }
            }
        }
    }
    items.into_values().take(32).map(|(_, item)| item).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn duplicate_nodes_cannot_borrow_one_anothers_explanations() {
        let files = [Source { path: "README.md".into(), text: "# Data flow\n~~~text\nGoods → Checking → Packing\nLoans → Checking → Payments\n~~~\nChecking sends a label to the wrapping machine.\nPacking receives the label.".into() }];
        let rows = collect(&files, &diagrams::collect(&files));
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].subject, "Packing");
    }
    #[test]
    fn explanations_stay_with_their_document_and_require_a_whole_symbol() {
        let files=[
            Source{path:"docs/design.md".into(),text:"# Flow\n~~~text\nDockTicket → PrintQueue → Invoice\n~~~\nDockTicketV2 stores a private note. DockTicket.flag records the account.\nPrintQueue sends the accepted slip to the printer.\n| Field | Meaning |\n|---|---|\n| Invoice | Digital billing record |\n## Examples\nDockTicket stores sample data.\n".into()},
            Source{path:"README.md".into(),text:"# Other\nDockTicket stores a different receipt.\n".into()},
        ];
        let rows = collect(&files, &diagrams::collect(&files));
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(rows.iter().any(|n| n.subject == "Invoice" && n.source.line == Some(9)));
        assert!(rows.iter().any(|n| n.subject == "PrintQueue" && n.source.label.contains("printer")));
    }
    #[test]
    fn no_command_or_sensitive_inline_value_appears_as_an_explanation() {
        for sentence in [
            "\x60cargo test\x60 produces an invoice.",
            "Please confirm the operation.",
            "Ledger writes \x60secret_key\x60 to storage.",
            "Cart sends https://example.com",
            "Ledger receives \x60unfinished",
        ] {
            assert_eq!(prose(sentence), None, "{sentence}");
        }
    }
}
