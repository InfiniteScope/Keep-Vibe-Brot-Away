//! Read only literal Rust test declarations and direct assertions. The lexer
//! keeps comments, strings, macro bodies and neighbouring functions separate.
//! No macro expansion, code execution or persistence of test input.
mod stream;

use super::{files::Pair, observations::private, Item, Kind, Source};
use proc_macro2::{Delimiter, Group, TokenStream, TokenTree as T};
use std::collections::BTreeMap;

fn punct(t: &T, c: char) -> bool {
    matches!(t, T::Punct(p) if p.as_char() == c)
}

fn parens(g: &Group) -> bool {
    g.delimiter() == Delimiter::Parenthesis
}

// Only descend into inline modules. An identically named test in two modules
// would give an ambiguous cargo filter, so suppress both in that case.
fn declarations(code: &str) -> Option<BTreeMap<String, Option<Group>>> {
    let mut cases = BTreeMap::new();
    if !code.contains("test") {
        return Some(cases);
    }
    let mut modules = vec![code.parse::<TokenStream>().ok()?];
    while let Some(module) = modules.pop() {
        let tokens = module.into_iter().collect::<Vec<_>>();
        let mut rest = tokens.as_slice();
        while !rest.is_empty() {
            let mut test = false;
            let mut enabled = true;
            while let [hash, T::Group(attr), tail @ ..] = rest {
                if !punct(hash, '#') || attr.delimiter() != Delimiter::Bracket {
                    break;
                }
                rest = tail;
                let attr = attr.stream().into_iter().collect::<Vec<_>>();
                match attr.as_slice() {
                    [T::Ident(id)] if id == "test" => test = true,
                    [T::Ident(rt), a, b, T::Ident(id), ..]
                        if rt == "tokio" && punct(a, ':') && punct(b, ':') && id == "test" =>
                    {
                        test = true
                    }
                    [T::Ident(id), T::Group(args)] if id == "cfg" => {
                        let mut args = args.stream().into_iter();
                        enabled &= matches!(args.next(), Some(T::Ident(i)) if i == "test")
                            && args.next().is_none();
                    }
                    [T::Ident(id), ..] if id == "doc" || id == "allow" => {}
                    _ => enabled = false,
                }
            }
            if let [T::Ident(id), tail @ ..] = rest {
                if id == "pub" {
                    rest = tail;
                    if let [T::Group(g), tail @ ..] = rest {
                        if parens(g) {
                            rest = tail;
                        }
                    }
                }
            }
            if let [T::Ident(id), tail @ ..] = rest {
                if id == "async" {
                    rest = tail;
                }
            }
            match rest {
                [T::Ident(id), T::Ident(_), T::Group(body), tail @ ..]
                    if id == "mod" && body.delimiter() == Delimiter::Brace =>
                {
                    if enabled {
                        modules.push(body.stream());
                    }
                    rest = tail;
                }
                [T::Ident(id), T::Ident(name), T::Group(args), T::Group(body), tail @ ..]
                    if id == "fn"
                        && test
                        && enabled
                        && parens(args)
                        && args.stream().is_empty()
                        && body.delimiter() == Delimiter::Brace =>
                {
                    let name = name.to_string();
                    if name.len() <= 80
                        && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
                        && !private(&name)
                    {
                        cases
                            .entry(name)
                            .and_modify(|e| *e = None)
                            .or_insert_with(|| Some(body.clone()));
                    }
                    rest = tail;
                }
                [_, tail @ ..] => rest = tail,
                [] => break,
            }
        }
    }
    Some(cases)
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Case {
    Lines,
    Utf8,
    Sessions,
    Previous,
    Malformed,
    Project,
}

fn calls(tokens: &[T], accept: impl Fn(&str) -> bool) -> bool {
    tokens.windows(2).any(
        |w| matches!(w, [T::Ident(id), T::Group(args)] if parens(args) && accept(&id.to_string())),
    )
}

fn rejects(tokens: &[T], function: &str) -> bool {
    if let [T::Ident(id), bang, T::Group(group)] = tokens {
        if id == "matches" && punct(bang, '!') {
            let args = group.stream().into_iter().collect::<Vec<_>>();
            let mut parts = args.split(|t| punct(t, ','));
            return calls(parts.next().unwrap_or_default(), |f| f == function)
                && matches!(parts.next(), Some([T::Ident(err), T::Group(_)]) if err == "Err");
        }
    }
    matches!(tokens, [head @ .., dot, T::Ident(result), T::Group(args)]
        if punct(dot, '.') && result == "is_err" && parens(args) && args.stream().is_empty()
            && !head.iter().any(|t| matches!(t, T::Punct(p) if !matches!(p.as_char(), ':' | '.')))
            && calls(head, |f| f == function))
}

// Relate an asserted length or decoded text to a local stream result. Ignore
// the optional assertion message, nested statements and unrelated variables.
fn classify(name: &str, body: &Group) -> Option<Case> {
    let chunk = name.split('_').any(|s| matches!(s, "chunk" | "chunks"));
    if !chunk
        && !["session", "malformed", "previous", "different_project"]
            .iter()
            .any(|s| name.contains(s))
    {
        return None;
    }
    let tokens = body.stream().into_iter().collect::<Vec<_>>();
    let mut locals = stream::Locals::default();
    for (id, stmt) in tokens.split(|t| punct(t, ';')).enumerate() {
        if let [T::Ident(kw), rest @ ..] = stmt {
            if kw == "let" {
                if chunk {
                    locals.bind(rest, id);
                }
                continue;
            }
        }
        let [T::Ident(mac), bang, T::Group(group)] = stmt else {
            continue;
        };
        if !punct(bang, '!') || !parens(group) {
            continue;
        }
        let args = group.stream().into_iter().collect::<Vec<_>>();
        let mut args = args.split(|t| punct(t, ','));
        let lhs = args.next().unwrap_or_default();
        let rhs = args.next().unwrap_or_default();
        if mac == "assert_ne"
            && name.contains("session")
            && name.contains("separate")
            && [lhs, rhs]
                .iter()
                .all(|a| calls(a, |f| f.ends_with("fingerprint")))
        {
            return Some(Case::Sessions);
        }
        if mac == "assert" {
            if name.contains("malformed")
                && name.contains("json")
                && ["load", "from_str", "from_slice", "parse"]
                    .iter()
                    .any(|f| rejects(lhs, f))
            {
                return Some(Case::Malformed);
            }
            if name.contains("reject")
                && name.contains("different_project")
                && name.contains("save")
                && rejects(lhs, "save")
            {
                return Some(Case::Project);
            }
        }
        if mac != "assert_eq" {
            continue;
        }
        if name.contains("fail")
            && name.contains("previous")
            && (name.contains("snapshot") || name.contains("backup"))
            && calls(lhs, |f| f == "read")
            && !rhs.is_empty()
        {
            return Some(Case::Previous);
        }
        let [T::Ident(result), rest @ ..] = lhs else {
            continue;
        };
        let Some(case) = locals.result(&result.to_string()) else {
            continue;
        };
        let [T::Literal(expected)] = rhs else {
            continue;
        };
        let value = expected.to_string();
        if case == Case::Lines
            && name.split('_').any(|s| matches!(s, "line" | "lines"))
            && matches!(rest, [dot, T::Ident(id), T::Group(g)]
            if punct(dot, '.') && id == "len" && parens(g) && g.stream().is_empty())
            && value.parse::<u32>().is_ok_and(|n| n >= 2)
        {
            return Some(Case::Lines);
        }
        if (name.contains("utf8") || name.contains("multibyte"))
            && name.contains("split")
            && case == Case::Utf8
            && rest.is_empty()
            && value.starts_with('"')
            && !value.is_ascii()
        {
            return Some(Case::Utf8);
        }
    }
    None
}

fn description(case: Case) -> (&'static str, &'static str, &'static str) {
    match case {
        Case::Lines => (
            "新增测试，检查流式响应一次收到多行时会不会漏读",
            "多条消息一起到达时，漏掉一行就可能让整段回复缺字或无法解析。",
            "把多行示例一次送入，再按行分开发送。对比两次的行数和内容。",
        ),
        Case::Utf8 => (
            "新增测试，检查流式响应中被拆开的字符能否还原",
            "一个汉字的字节可能分两次抵达。过早解码可能让原文出现乱码。",
            "在一个汉字的字节中间分块，按顺序送入，核对拼接的文字与原文是否一致。",
        ),
        Case::Sessions => (
            "新增检查，确认不同会话不会被当成同一条记录",
            "两个任务同时处理相似内容时，如果记录被合并，其中一次活动就可能消失。",
            "在两个主会话中执行相同操作，检查两条记录能否分别找到。",
        ),
        Case::Previous => (
            "新增检查，确认写入失败时能否保留旧数据",
            "保存中断时，上一份可用记录是恢复工作的重要依据。",
            "在临时目录运行对应用例，核对模拟失败后读到的内容是否与写入前相同。",
        ),
        Case::Malformed => (
            "新增了错误 JSON 输入的测试",
            "读取损坏的数据时，应该能分辨内容有误和数据为空。",
            "用一份损坏的临时 JSON 样本运行对应用例，检查是否明确报告解析错误。",
        ),
        Case::Project => (
            "新增了跨项目写入的拒绝测试",
            "若项目归属判断有误，一个项目的记录可能出现在另一个项目里。",
            "用两个临时项目复查归属不一致的输入，核对错误提示和目标项目是否保持原样。",
        ),
    }
}

pub(super) fn summarize(file: &Pair, out: &mut Vec<Item>) {
    if !file.new.contains("test") {
        return;
    }
    let (Some(old), Some(new)) = (declarations(&file.old), declarations(&file.new)) else {
        return;
    };
    let mut first = None;
    let mut found = BTreeMap::new();
    for (name, body) in &new {
        let Some(body) = body else { continue };
        if old.contains_key(name) {
            continue;
        }
        first.get_or_insert(name);
        if let Some(case) = classify(name, body) {
            found.entry(case).or_insert(name);
        }
    }
    let Some(first) = first else { return };
    let source = |name: &str| {
        // A second mention in documentation or a fixture could be a false
        // location. In that case keep the test filter and omit the line number.
        let needle = format!("fn {name}");
        let line = (file.new.matches(name).count() == 1)
            .then(|| {
                file.new
                    .lines()
                    .position(|line| {
                        line.split_once(&needle)
                            .is_some_and(|(_, tail)| tail.trim_start().starts_with('('))
                    })
                    .map(|i| i + 1)
            })
            .flatten();
        Source {
            path: file.path.clone(),
            line,
            detail: format!("可单独运行 cargo test {name}"),
        }
    };
    if found.is_empty() {
        out.push(Item {
            kind: Kind::Test,
            title: "发现可单独运行的新测试".into(),
            impact: "可以先检查这一个用例，缩小排查范围。仅凭测试声明无法确认应用行为是否改变。".into(),
            check: format!("在对应的 Cargo 项目运行 cargo test {first}。确认至少匹配一个测试，核对该用例的结果。"),
            sources: vec![source(first)],
        });
        return;
    }
    // One streaming observation per file, with both checks when available.
    if let (Some(lines), Some(utf8)) = (found.get(&Case::Lines), found.get(&Case::Utf8)) {
        out.push(Item {
            kind: Kind::Stream,
            title: "新增测试，检查流式响应会不会漏行或出现乱码".into(),
            impact: "多行消息可能一起到达，一个字符也可能分两次抵达。处理不当会让回复缺内容或出现乱码。".into(),
            check: "把同一段多行中文一次送入，再从一个汉字的字节中间分块送入。核对两次的行数和文字是否都与原文一致。".into(),
            sources: vec![source(lines), source(utf8)],
        });
        found.remove(&Case::Lines);
        found.remove(&Case::Utf8);
    }
    for (case, name) in found {
        let (title, impact, check) = description(case);
        out.push(Item {
            kind: if matches!(case, Case::Lines | Case::Utf8) {
                Kind::Stream
            } else {
                Kind::Scenario
            },
            title: title.into(),
            impact: impact.into(),
            check: check.into(),
            sources: vec![source(name)],
        });
    }
}
