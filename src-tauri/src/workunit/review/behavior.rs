//! Duration changes need a unique declaration, an arithmetic use and a known meaning.
use super::*;

records! { runtime struct Limits<'a> { seconds: BTreeMap<&'a str, Option<u64>>, used: BTreeSet<&'a str> } }

fn seconds(mut expr: Tokens) -> Option<u64> {
    let mut product = 1u64;
    while let [Lit(n), P(op @ ('*' | ';')), tail @ ..] = expr {
        product = product.checked_mul(n.replace('_', "").parse::<u64>().ok()?)?;
        return_if!(*op == ';', (1..=31_536_000).contains(&product).then_some(product));
        expr = tail;
    }
    None
}

fn timing_operand(before: Tokens, after: Tokens) -> bool {
    return_if!(matches!(before, [.., P(':' | '.')]) || matches!((before, after), ([.., P('<')], [P('>' | ','), ..])), false);
    matches!(before, [.., P('<' | '>' | '+' | '-')] | [.., P('<' | '>' | '+' | '-'), P('=')]) || matches!(after, [P('<' | '>' | '+' | '-'), ..])
}

fn test_attr(attr: Tokens) -> bool {
    attr.iter().any(|t| match t {
        Id("test") => true,
        Par(args) | Bracket(args) | Block(args) => test_attr(args),
        _ => false,
    })
}

fn limits<'a>(tokens: Tokens<'a>) -> Limits<'a> {
    let mut result = Limits::default();
    let valid = |s: &str| s.ends_with("_SECS") && s.len() <= 64 && !private(s) && s.bytes().all(|b| b.is_ascii_uppercase() || b == b'_');
    let in_macro = |head: Tokens| matches!(head, [.., P('!')] | [.., Id("macro_rules"), P('!'), Id(_)]);
    let mut work = vec![(tokens, true)];
    while let Some((body, root)) = work.pop() {
        for (i, token) in body.iter().enumerate() {
            let (head, tail) = (&body[..i], &body[i + 1..]);
            match *token {
                Bracket(a) if matches!(head, [.., P('#')]) && test_attr(a) => break,
                Bracket(_) if matches!(head, [.., P('#')]) => continue,
                Par(g) | Block(g) | Bracket(g) => when!(!in_macro(head) => work.push((g, false))),
                Id(name) if valid(name) && matches!(head, [.., Id("const")]) => {
                    let value = match tail {
                        [P(':'), Id(_), P('='), expr @ ..] if root => seconds(expr),
                        _ => None,
                    };
                    result.seconds.entry(name).and_modify(|s| *s = None).or_insert(value);
                }
                Id(name) if valid(name) && timing_operand(head, tail) => _ = result.used.insert(name),
                _ => {}
            }
        }
    }
    result
}

fn evidence(file: &Pair, key: &str, detail: String, declaration: bool) -> Source {
    let mut lines = file.new.lines().enumerate().filter(|(_, line)| {
        return_if!(!line.contains(key), false);
        let words: Vec<_> = line.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').filter(|s| !s.is_empty()).collect();
        if declaration {
            words.windows(2).any(|pair| pair == ["const", key])
        } else {
            !line.contains("const ") && line.contains(['<', '>', '+', '-']) && words.contains(&key)
        }
    });
    file.at(lines.next().map(|(i, _)| i + 1).filter(|_| lines.next().is_none()), detail)
}

fn interval(n: u64) -> String {
    return_if!(n.is_multiple_of(3600), format!("{} 小时", n / 3600));
    return_if!(n.is_multiple_of(60), format!("{} 分钟", n / 60));
    format!("{n} 秒")
}

// Old snapshots store the threshold on a local source. Reconstruct only
// bounded integers and known units. Never copy identifiers or source text.
pub(super) fn focus(sources: &[Source]) -> Option<Focus> {
    let [declaration, use_site] = sources else { return None };
    return_if!(declaration.path != use_site.path || use_site.detail != "使用该值计算时间范围", None);
    let (key, value) = declaration.detail.split_once(" · ")?;
    return_if!(!key.ends_with("_SECS") || !key.bytes().all(|b| b.is_ascii_uppercase() || b == b'_' || b.is_ascii_digit()), None);
    let (number, unit) = value.split_once(' ')?;
    let n = number.parse::<u64>().ok()?.checked_mul(match unit {
        "小时" => 3600,
        "分钟" => 60,
        "秒" => 1,
        _ => return None,
    })?;
    return_if!(!(1..=31_536_000).contains(&n) || interval(n) != value, None);
    let (subject, question, risk, test) = if key.contains("DEDUP") {
        (
            "去重时间",
            "重复消息会被吞掉还是再记一次",
            "若边界算错，可能丢掉一次有效操作，或给同一条消息发两次通知。",
            "分别重放同一事件，核对合并和新增的分界",
        )
    } else if key.contains("COOLDOWN") {
        ("冷却时间", "再次操作会被拦住吗", "界面已允许点击时，后台仍可能判定处于冷却期。", "分别触发同一操作，对照按钮状态和后台是否接受")
    } else if key.contains("TTL") {
        (
            "有效期",
            "旧记录还读得出来吗",
            "清理和读取若使用不同的到期条件，过期内容可能仍可见。",
            "分别读取同一条测试记录，核对过期后即使还没清理也无法读到",
        )
    } else {
        return None;
    };
    Some(Focus::new(
        8,
        format!("刚好过了 {}，{question}？", interval(n)),
        format!("{subject}设为 {n} 秒，代码已引用这个值。"),
        risk,
        &format!("用测试时钟在第 {}、{n}、{} 秒{test}。", n - 1, n + 1),
    ))
}

pub(super) fn timing(file: &Pair, out: &mut Vec<Item>, old: Tokens, new: Tokens) {
    return_if!(!file.new.contains("_SECS"));
    let (old, new) = (limits(old), limits(new));
    for (key, value) in new.seconds {
        let previous = old.seconds.get(key).copied().flatten();
        let Some(value) = value.filter(|_| previous != value && new.used.contains(key)) else { continue };
        let limits = guides! { rows
            "DEDUP" => "去重时间", "短时间内重复收到同一内容时，你可能只看到一次记录。", "用同一份测试数据分别在时间范围内和过期后重放，检查第二次是否先被合并、过期后再单独出现。";
            "COOLDOWN" => "冷却时间", "刚处理过同一类操作后，下一次触发可能需要等待。", "在冷却结束前后各触发一次相同操作，检查只有仍在冷却时才会受限。";
            "TTL" => "暂存有效期", "超时后，暂存内容可能不再保留。", "用测试时钟分别模拟到期前和到期后，检查暂存内容何时被清理。";
        };
        let Some((_, (label, impact, check))) = limits.into_iter().find(|(k, _)| key.contains(k)) else { continue };
        let delay = interval(value);
        let title = match previous {
            Some(v) => format!("{label}从 {}改为 {delay}", interval(v)),
            None => format!("{label}设为 {delay}"),
        };
        out.push(finding!(Kind::Timing, title, impact, check;
            evidence(file, key, format!("{key} · {delay}"), true), evidence(file, key, "使用该值计算时间范围".into(), false)));
    }
}
