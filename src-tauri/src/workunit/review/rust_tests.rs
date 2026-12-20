//! Tests can explain the point of a new scenario, never its result.
mod stream;

use super::*;

// An ambiguous short name cannot prove which test the command checks.
fn declarations<'a>(module: Tokens<'a>) -> BTreeMap<&'a str, Option<Tokens<'a>>> {
    let (mut cases, mut modules) = (BTreeMap::new(), vec![module]);
    let valid = |s: &str| s.len() <= 80 && !private(s) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    while let Some(mut rest) = modules.pop() {
        while !rest.is_empty() {
            let (mut test, mut enabled) = (false, true);
            while let [P('#'), Bracket(attr), tail @ ..] = rest {
                match *attr {
                    [Id("test")] | [Id("tokio"), P(':'), P(':'), Id("test"), ..] => test = true,
                    [Id("cfg"), Par([Id("test")])] | [Id("doc" | "allow"), ..] => {}
                    _ => enabled = false,
                }
                rest = tail;
            }
            when!(let [Id("pub"), Par(_), tail @ ..] | [Id("pub"), tail @ ..] = rest => rest = tail);
            when!(let [Id("async"), tail @ ..] = rest => rest = tail);
            rest = match rest {
                [Id("mod"), Id(_), Block(body), tail @ ..] => {
                    when!(enabled => modules.push(*body));
                    tail
                }
                [Id("fn"), Id(name), Par([]), Block(body), tail @ ..] => {
                    when!(enabled && test && valid(name) => cases.entry(*name).and_modify(|e| *e = None).or_insert(Some(*body)));
                    tail
                }
                [_, tail @ ..] => tail,
                [] => break,
            };
        }
    }
    cases
}

fn arguments(input: Tokens) -> (Tokens, Tokens) {
    let mut parts = input.split(|t| matches!(t, P(',')));
    (parts.next().unwrap_or_default(), parts.next().unwrap_or_default())
}

fn call_args<'a>(tokens: Tokens<'a>, accept: impl Fn(&str) -> bool) -> Option<Tokens<'a>> {
    tokens.windows(2).find_map(|w| match w {
        [Id(name), Par(args)] if accept(name) => Some(*args),
        _ => None,
    })
}

fn rejects(expr: Tokens, functions: &[&str]) -> bool {
    let call =
        |head: Tokens| !head.iter().any(|t| matches!(t,P(c) if !matches!(c,':'|'.'))) && call_args(head, |f| functions.contains(&f)).is_some();
    match expr {
        [Id("matches"), P('!'), Par(args)] => matches!(arguments(args), (first, [Id("Err"), Par(_)]) if call(first)),
        [head @ .., P('.'), Id("is_err"), Par([])] => call(head),
        _ => false,
    }
}

fn classify(name: &str, body: Tokens) -> Option<Case> {
    let chunk = name.split('_').any(|s| matches!(s, "chunk" | "chunks"));
    let has = |terms: &[&str]| terms.iter().all(|s| name.contains(s));
    return_if!(!chunk && !contains_any(name, &["session", "malformed", "previous", "different_project"]), None);
    use Case::*;
    let lines = name.split('_').any(|s| matches!(s, "line" | "lines"));
    let split = name.contains("split") && (name.contains("utf8") || name.contains("multibyte"));
    let saved = has(&["fail", "previous"]) && (name.contains("snapshot") || name.contains("backup"));
    let mut locals = stream::Locals::default();
    for (id, stmt) in body.split(|t| matches!(t, P(';'))).enumerate() {
        when!(let (true, [Id("let"), rest @ ..]) = (chunk, stmt) => locals.bind(rest, id));
        let [Id(mac), P('!'), Par(args)] = stmt else { continue };
        let (lhs, rhs) = arguments(args);
        let fingerprint = |arg| call_args(arg, |f| f.ends_with("fingerprint")).is_some();
        let json_load = ["load", "from_str", "from_slice", "parse"];
        match *mac {
            "assert_ne" if has(&["session", "separate"]) && fingerprint(lhs) && fingerprint(rhs) => return Some(Sessions),
            "assert" if has(&["malformed", "json"]) && rejects(lhs, &json_load) => return Some(Malformed),
            "assert" if has(&["reject", "different_project", "save"]) && rejects(lhs, &["save"]) => return Some(Project),
            "assert_eq" if saved && call_args(lhs, |f| f == "read").is_some() && !rhs.is_empty() => return Some(Previous),
            "assert_eq" if chunk => {
                let ([Id(result), rest @ ..], [Lit(value)]) = (lhs, rhs) else { continue };
                let case = locals.result(result);
                let count = lines && matches!(rest, [P('.'), Id("len"), Par([])]) && value.parse::<u32>().is_ok_and(|n| n >= 2);
                let text = split && rest.is_empty() && value.starts_with('"') && !value.is_ascii();
                return_if!((case == Some(Lines) && count) || (case == Some(Utf8) && text), case);
            }
            _ => {}
        }
    }
    None
}

guides!(verified_case, enum Case {
    Lines => "新增测试，检查流式响应一次收到多行时会不会漏读", "多条消息一起到达时，漏掉一行就可能让整段回复缺字或无法解析。", "把多行示例一次送入，再按行分开发送。对比两次的行数和内容。";
    Utf8 => "新增测试，检查流式响应中被拆开的字符能否还原", "一个汉字的字节可能分两次抵达。过早解码可能让原文出现乱码。", "在一个汉字的字节中间分块，按顺序送入，核对拼接的文字与原文是否一致。";
    Sessions => "新增检查，确认不同会话不会被当成同一条记录", "两个任务同时处理相似内容时，如果记录被合并，其中一次活动就可能消失。", "在两个主会话中执行相同操作，检查两条记录能否分别找到。";
    Previous => "新增检查，确认写入失败时能否保留旧数据", "保存中断时，上一份可用记录是恢复工作的重要依据。", "在临时目录运行对应用例，核对模拟失败后读到的内容是否与写入前相同。";
    Malformed => "新增了错误 JSON 输入的测试", "读取损坏的数据时，应该能分辨内容有误和数据为空。", "用一份损坏的临时 JSON 样本运行对应用例，检查是否明确报告解析错误。";
    Project => "新增了跨项目写入的拒绝测试", "若项目归属判断有误，一个项目的记录可能出现在另一个项目里。", "用两个临时项目复查归属不一致的输入，核对错误提示和目标项目是否保持原样。";
});

pub(super) fn focus(title: &str) -> Option<Focus> {
    let case = Case::from_title(title)?;
    let (rank, question, risk, check) = match case {
        Case::Previous => (
            2,
            "保存到一半断了，重启后还能读到上次的数据吗？",
            "报错后内存里还能读，磁盘上的原文件却可能已经被截断。",
            "先写一份可识别的旧记录，模拟第二次写入失败。另开进程重读，内容应与旧记录逐字一致。",
        ),
        Case::Project => (
            2,
            "写错项目被拒绝了，目标文件有没有先被改掉？",
            "返回错误只能说明拒绝了请求，不能证明拒绝发生在落盘之前。",
            "给两个临时项目放入不同记录，交叉传入项目标识。写入应被拒绝，重读两边都应保持原样。",
        ),
        Case::Sessions => (
            6,
            "两个会话同一秒做同一件事，会被合并成一次吗？",
            "标识不同，仍可能在后续去重或汇总时被合并。",
            "让两个会话同秒提交相同内容，再重放其中一个事件。最终应有两条独立记录，每个会话各一条。",
        ),
        Case::Malformed => (
            7,
            "损坏的记录会被当成空数据覆盖掉吗？",
            "解析报错后若仍按空记录保存，可恢复的原文也会丢失。",
            "用截断的临时 JSON 触发读取和保存。应提示读取失败，原文件内容和长度都不变。",
        ),
        Case::Utf8 | Case::Lines => return None,
    };
    Some(Focus::new(rank, question, format!("{}。", case.guide().0), risk, check))
}

pub(super) fn summarize(file: &Pair, out: &mut Vec<Item>, old: Tokens, new: Tokens) {
    return_if!(!file.new.contains("test"));
    let (old, new) = (declarations(old), declarations(new));
    let mut new = new.into_iter().filter(|(name, _)| !old.contains_key(name)).filter_map(|(name, body)| Some((name, body?))).peekable();
    let Some(&(first, _)) = new.peek() else { return };
    let cases = new.filter_map(|(name, body)| Some((classify(name, body)?, name)));
    // Keep the lexically first name for each case.
    let mut found = cases.unique_by(|(case, _)| *case).collect::<BTreeMap<_, _>>();
    let source = |name: &str| {
        // A second mention in documentation or a fixture could be a false
        // location. In that case keep the test filter and omit the line number.
        let (needle, mut lines) = (format!("fn {name}"), file.new.lines());
        let declaration = |line: &str| line.split_once(&needle).is_some_and(|(_, tail)| tail.trim_start().starts_with('('));
        let line = lines.position(declaration).filter(|_| file.new.matches(name).count() == 1).map(|i| i + 1);
        file.at(line, format!("可单独运行 cargo test {name}"))
    };
    if found.is_empty() {
        let check = format!("在对应的 Cargo 项目运行 cargo test {first}。确认至少匹配一个测试，核对该用例的结果。");
        out.push(super::observations::test_declaration(check, source(first)));
        return;
    }
    // One streaming observation per file, with both checks when available.
    if let (Some(lines), Some(utf8)) = (found.get(&Case::Lines), found.get(&Case::Utf8)) {
        out.push(finding!(Kind::Stream, "新增测试，检查流式响应会不会漏行或出现乱码",
            "多行消息可能一起到达，一个字符也可能分两次抵达。处理不当会让回复缺内容或出现乱码。",
            "把同一段多行中文一次送入，再从一个汉字的字节中间分块送入。核对两次的行数和文字是否都与原文一致。";
            source(lines),source(utf8)));
        found.remove(&Case::Lines);
        found.remove(&Case::Utf8);
    }
    for (case, name) in found {
        let (title, impact, check) = case.guide();
        let kind = if matches!(case, Case::Lines | Case::Utf8) { Kind::Stream } else { Kind::Scenario };
        out.push(finding!(kind, title, impact, check; source(name)));
    }
}
