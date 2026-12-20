//! Project-independent, local discovery. A user-facing description supplies
//! the claim. Code and test declarations supply separate, weaker corroboration.
use super::*;

fn key(label: &str) -> String {
    label.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

fn action(line: &str, scope: documents::Section) -> Option<(&str, &str)> {
    if scope == documents::Section::Ignore || claims::is_field(line) {
        return None;
    }
    let list = documents::item(line);
    let item = list.unwrap_or(line);
    let (title, tail) = if let Some((name, desc)) = item.strip_prefix("**").and_then(|s| s.split_once("**")) {
        if !desc.is_empty() && !name.ends_with(['.', '。', ':', '：']) && !desc.starts_with([' ', ':', '：', '-', '—']) {
            return None;
        }
        (name, desc)
    } else if scope == documents::Section::Actions {
        if let Some(heading) = item.strip_prefix("### ") { (heading, "") } else { list?.split_once([':', '：'])? }
    } else {
        return None;
    };
    let title = title.trim().trim_end_matches(['。', '.', ':', '：']);
    if documents::conditional(title, tail) || key(title).chars().count() < 2 {
        return None;
    }
    let clean = tail.trim_start_matches([' ', ':', '：', '-', '—']);
    if claims::unavailable(title) || claims::unavailable(clean) {
        return None;
    }
    Some((title, clean))
}

fn signature<'a>(line: &'a str, file: &Source, is_test: bool) -> Option<(&'a str, &'static str)> {
    if ["//", "/*", "# ", "<!--"].iter().any(|p| line.starts_with(p)) {
        return None;
    }
    if is_test {
        let body =
            ["test(", "it(", "def test_", "async def test_", "fn ", "async fn ", "func Test"].iter().find_map(|s| line.strip_prefix(s))?;
        return Some((body.trim_start_matches(['\'', '"']).split(['\'', '"', '(']).next()?, "测试声明提及此操作"));
    }
    if (line.starts_with("<button") || line.starts_with("<Button"))
        && matches!(file.name().rsplit_once('.').map(|(_, ext)| ext), Some("tsx" | "jsx" | "vue" | "svelte"))
    {
        let (_, tail) = line.split_once('>')?;
        let (label, _) = tail.split_once("</")?;
        return (!label.contains(['<', '{', '}'])).then_some((label, "界面按钮声明"));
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
    let (value, args) = literal[1..].split_once(q)?;
    // A client's get("/reports") is not a declaration of a server route.
    let route = prefix.starts_with('@') && prefix.contains('.')
        || matches!(prefix.split_once('.').map(|(name, _)| name), Some("app" | "router" | "server")) && args.trim_start().starts_with(',');
    match prefix.rsplit('.').next()? {
        "get" | "post" | "put" | "delete" | "patch" | "route" if value.starts_with('/') && route => Some((value, "同名路由声明")),
        "command" | "add_parser" | "subcommand" if prefix.contains('.') => Some((value, "同名子命令声明")),
        _ => None,
    }
}

fn clues(files: &[Source]) -> BTreeMap<String, Vec<(&Source, usize, &'static str)>> {
    let mut result = BTreeMap::<String, Vec<_>>::new();
    for file in files.iter().filter(|f| !documents::document(&f.path)) {
        let is_test = file.test();
        let mut comment = false;
        let lines = if file.name().ends_with(".py") {
            itertools::Either::Left(targets::python_lines(file).map(|(n, s)| (n, s.trim_start())))
        } else {
            itertools::Either::Right(targets::code(file))
        };
        for (n, line) in lines {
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
            let Some((label, kind)) = signature(line, file, is_test) else { continue };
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

/// A quoted label alone may refer to a setting, a screen or an unrelated
/// action. Require an activation verb and a shared word or Chinese bigram.
fn activation(name: &str, text: &str, known: impl Fn(&str) -> bool) -> Option<String> {
    for (open, close) in [('「', '」'), ('“', '”'), ('"', '"')] {
        let mut rest = text;
        while let Some((before, after)) = rest.split_once(open) {
            let Some((label, tail)) = after.split_once(close) else { break };
            rest = tail;
            let lead = before.rsplit(['。', '，', ',', '.', ';', '；']).next().unwrap_or_default().trim().to_ascii_lowercase();
            let literal = ["点击", "单击", "点", "按下", "选择", "click", "press", "select", "tap", "click the", "click on"];
            if !(literal.contains(&lead.as_str()) || (lead.starts_with('点') && lead.ends_with('的') && lead.chars().count() <= 14)) {
                continue;
            }
            let anchor = key(label);
            if anchor.chars().count() >= 2
                && known(&anchor)
                && (key(name).contains(&anchor)
                    || label
                        .split_whitespace()
                        .any(|word| word.len() >= 4 && word.is_ascii() && name.split_whitespace().any(|n| n.eq_ignore_ascii_case(word)))
                    || label.chars().tuple_windows().any(|(a, b)| !a.is_ascii() && !b.is_ascii() && name.contains(&format!("{a}{b}"))))
            {
                return Some(anchor);
            }
        }
    }
    None
}

fn actions(doc: &Source) -> impl Iterator<Item = Capability> + '_ {
    let lines = documents::sections(&doc.text).collect_vec();
    let mut items = Vec::new();
    for (index, &(n, scope, raw)) in lines.iter().enumerate() {
        let Some((title, body)) = action(raw, scope) else { continue };
        let Some(name) = entries::prose(title, 48) else { continue };
        let mut cap = Capability { id: format!("flow-{}", short_id(key(&name), 20)), name, ..Default::default() };
        cap.cite("document", &doc.path, Some(n), "文档描述的操作");
        if !body.is_empty() {
            let Some(safe) = claims::safe_description(body) else { continue };
            claims::stated(&mut cap, &doc.path, n, &safe);
            cap.purpose = safe;
        }
        // Bind only adjacent labelled fields. Do not jump over comments,
        // code samples, section changes or a subsequent item.
        for (offset, &(line, section, s)) in lines[index + 1..].iter().take(3).enumerate() {
            if n + offset + 1 != line || section != scope || !claims::is_field(s) {
                break;
            }
            claims::stated(&mut cap, &doc.path, line, s);
        }
        if cap.purpose.is_empty() && cap.output.is_empty() {
            continue;
        }
        let stated = cap.evidence.len() > 1;
        claims::infer(&mut cap);
        // A numbered architecture note is not a user operation. Outside a
        // user-facing section require a structured claim, or a README step.
        if scope == documents::Section::General
            && !stated
            && (doc.path.contains('/') || (cap.input.is_empty() && cap.output.is_empty() && cap.boundary.is_empty()))
        {
            continue;
        }
        items.push(cap);
    }
    items.into_iter()
}

fn reconcile(kept: &mut Capability, other: &Capability) {
    let normalized = |s: &str| s.trim().trim_end_matches(['。', '.', ';', '；']).to_ascii_lowercase();
    if kept.facets.contains_key("conflict")
        || kept.output.is_empty()
        || other.output.is_empty()
        || normalized(&kept.output) == normalized(&other.output)
    {
        return;
    }
    // A wording difference may be meaningful. Neither statement wins on
    // filename ordering. Retain both citations but no free-standing assertion.
    kept.facet("conflict", "同一操作有不同的结果说明，请对照原文核实适用条件。");
    kept.purpose.clear();
    kept.input.clear();
    kept.output.clear();
    kept.boundary.clear();
    for e in other.evidence.iter().filter(|e| e.kind == "document") {
        kept.cite("document", &e.path, e.line, &e.label);
    }
}

pub(super) fn describe(inventory: &mut Inventory, files: &[Source]) {
    let anchors = clues(files);
    let mut flows = BTreeMap::new();
    for doc in files.iter().filter(|f| documents::current(&f.path, &f.text)) {
        for mut cap in actions(doc) {
            if let Some(kept) = flows.get_mut(&cap.id) {
                reconcile(kept, &cap);
                continue;
            }
            if flows.len() >= 32 {
                continue;
            }
            let name = key(&cap.name);
            for term in std::iter::once(name).chain(activation(&cap.name, &cap.purpose, |term| anchors.contains_key(term))) {
                for (file, at, label) in anchors.get(&term).into_iter().flatten() {
                    let kind = if file.test() { "test" } else { "implementation" };
                    if cap.evidence.iter().filter(|c| c.kind == kind).count() >= 2 {
                        continue;
                    }
                    cap.cite(kind, &file.path, Some(*at), label);
                    cap.facet(kind, label);
                }
            }
            flows.insert(cap.id.clone(), cap);
        }
    }
    let mut found = flows.into_values().collect_vec();
    found.sort_by_key(|c| {
        (
            c.evidence[0].path.contains('/'),
            c.output.is_empty(),
            c.input.is_empty(),
            !c.facets.contains_key("implementation"),
            !c.facets.contains_key("test"),
            c.evidence[0].path.clone(),
            c.evidence[0].line,
        )
    });
    for cap in found.into_iter().take(12) {
        inventory.include(cap);
    }
}
