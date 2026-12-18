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
