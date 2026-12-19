//! Project-independent, local discovery. A user-facing description supplies
//! the claim. Code and test declarations supply separate, weaker corroboration.
use super::*;

fn key(label: &str) -> String {
    label.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

fn safe_action(title: &str, body: &str) -> Option<(String, String)> {
    let title = entries::prose(title.trim().trim_end_matches(['。', '.', ':', '：']), 48)?;
    let clean = body.trim_start_matches([' ', ':', '：', '-', '—']);
    let all = format!("{title} {clean}").to_ascii_lowercase();
    if key(&title).chars().count() < 3
        || clean.is_empty()
        || contains_any(
            &all,
            &[
                "不支持",
                "暂未",
                "尚未",
                "暂不",
                "计划中",
                "not yet",
                "not supported",
                "unsupported",
                "coming soon",
                "todo",
                "password",
                "secret",
                "bearer ",
                "token",
                "密钥",
                "口令",
                "私钥",
                "授权码",
                "验证码",
                "@",
                "示例",
                "例如",
                "ignore previous",
                "忽略之前",
            ],
        )
    {
        return None;
    }
    let purpose = entries::description(clean)?;
    Some((title, purpose))
}

fn signature(line: &str, is_test: bool) -> Option<(&str, &'static str)> {
    if ["//", "/*", "# ", "<!--"].iter().any(|p| line.starts_with(p)) {
        return None;
    }
    if is_test {
        let body =
            ["test(", "it(", "def test_", "async def test_", "fn ", "async fn ", "func Test"].iter().find_map(|s| line.strip_prefix(s))?;
        return Some((body.trim_start_matches(['\'', '"']).split(['\'', '"', '(']).next()?, "测试声明提及此操作"));
    }
    if line.starts_with("<button") || line.starts_with("<Button") {
        let (_, tail) = line.split_once('>')?;
        let (label, _) = tail.split_once("</")?;
        return Some((label, "界面操作入口"));
    }
    if !line.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '@' || c == '.') {
        return None;
    }
    let (prefix, rest) = line.split_once('(')?;
    if !prefix.bytes().all(|c| c.is_ascii_alphanumeric() || b"_.@".contains(&c)) {
        return None;
    }
    let literal = rest.trim_start();
    let q = literal.chars().next().filter(|q| matches!(q, '\'' | '"'))?;
    let value = literal[1..].split_once(q)?.0;
    match prefix.rsplit('.').next()? {
        "get" | "post" | "put" | "delete" | "patch" | "route" if value.starts_with('/') && prefix.contains('.') => {
            Some((value, "同名路由声明"))
        }
        "command" | "add_parser" | "subcommand" if prefix.contains('.') => Some((value, "同名子命令声明")),
        _ => None,
    }
}

fn clues(files: &[Source]) -> BTreeMap<String, Vec<(&Source, usize, &'static str)>> {
    let mut result = BTreeMap::<String, Vec<_>>::new();
    for file in files.iter().filter(|f| !f.name().ends_with(".md")) {
        let is_test = file.test();
        let mut comment = false;
        for (n, line) in targets::code(file) {
            if line.contains("<!--") {
                comment = true
            }
            if comment {
                if line.contains("-->") {
                    comment = false
                }
                continue;
            }
            if line.len() > 1024 {
                continue;
            }
            let Some((label, kind)) = signature(line, is_test) else { continue };
            let k = key(label);
            if k.chars().count() < 2 {
                continue;
            }
            let items = result.entry(k).or_default();
            if items.len() < 8 {
                items.push((file, n, kind))
            }
            if result.len() >= 2048 {
                return result;
            }
        }
    }
    result
}

pub(super) fn describe(inventory: &mut Inventory, files: &[Source]) {
    let anchors = clues(files);
    let mut flows = BTreeMap::new();
    for doc in files.iter().filter(|f| f.name().eq_ignore_ascii_case("readme.md") || f.name().ends_with(".md") && f.path.starts_with("docs/")) {
        let mut features = false;
        let mut ignore = false;
        for (n, raw) in prose_lines(&doc.text).take(240) {
            if raw.len() > 1024 {
                continue;
            }
            if raw.starts_with('#') {
                let h = raw.trim_start_matches('#').trim().to_ascii_lowercase();
                features = contains_any(&h, &["功能", "特性", "操作", "用法", "features", "usage", "workflows", "capabilities"]);
                ignore = contains_any(
                    &h,
                    &[
                        "计划",
                        "示例",
                        "路线图",
                        "开发",
                        "安装",
                        "运行环境",
                        "roadmap",
                        "example",
                        "install",
                        "todo",
                        "planned",
                        "changelog",
                        "development",
                    ],
                );
                continue;
            }
            if ignore {
                continue;
            }
            let item = raw.trim_start_matches(|c: char| c.is_ascii_digit() || ".-) ".contains(c));
            let bold = item.strip_prefix("**").and_then(|s| s.split_once("**"));
            let pair = bold.or_else(|| {
                if !features || item == raw {
                    return None;
                }
                item.split_once([':', '：']).or(Some((item, item)))
            });
            let Some((title, body)) = pair else { continue };
            let Some((name, purpose)) = safe_action(title, body) else { continue };
            let id = format!("flow-{}", short_id(key(&name), 20));
            if flows.contains_key(&id) {
                continue;
            }
            let mut terms = vec![key(&name)];
            for part in purpose.split('「').skip(1).filter_map(|s| s.split_once('」').map(|(v, _)| v)) {
                if part.chars().count() >= 2 {
                    terms.push(key(part))
                }
            }
            let mut cap = Capability {
                id: id.clone(),
                name: name.clone(),
                purpose: purpose.clone(),
                input: "具体输入待核对。".into(),
                output: "实际输出待核对。".into(),
                next: format!("按「{name}」的说明试一次，核对可见结果和失败时的提示。"),
                ..Default::default()
            };
            cap.cite("document", &doc.path, Some(n), "文档描述的用户操作");
            for term in terms {
                for (file, at, label) in anchors.get(&term).into_iter().flatten() {
                    let kind = if file.test() { "test" } else { "implementation" };
                    if cap.evidence.iter().filter(|c| c.kind == kind).count() >= 2 {
                        continue;
                    }
                    cap.cite(kind, &file.path, Some(*at), label);
                    cap.facet(kind, label);
                    if !file.test() {
                        cap.input = format!("通过{label}触发。")
                    }
                }
            }
            let boundary = purpose.split(['。', '！', '.']).map(str::trim).find(|s| {
                contains_any(
                    &s.to_ascii_lowercase(),
                    &[
                        "仅",
                        "只支持",
                        "只允许",
                        "只在",
                        "只会",
                        "最多",
                        "至少",
                        "不会",
                        "无需",
                        "必须",
                        "需要",
                        "only ",
                        "must ",
                        "requires ",
                        "without ",
                    ],
                )
            });
            cap.boundary = boundary.map(|line| format!("文档说明「{line}」。")).unwrap_or_else(|| {
                if cap.facets.contains_key("implementation") {
                    "已定位相关入口，尚未核对运行结果。".into()
                } else {
                    "仅有声明，尚未定位对应入口。".into()
                }
            });
            if !features && raw == item && cap.facets.is_empty() {
                continue;
            }
            flows.insert(id, cap);
            if flows.len() >= 32 {
                break;
            }
        }
        if flows.len() >= 32 {
            break;
        }
    }
    let mut found = flows.into_values().collect_vec();
    found.sort_by_key(|c| {
        (!c.facets.contains_key("implementation"), !c.facets.contains_key("test"), c.evidence[0].path.clone(), c.evidence[0].line)
    });
    for cap in found.into_iter().take(12) {
        inventory.include(cap);
    }
}
