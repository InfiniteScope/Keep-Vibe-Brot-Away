//! Time limits require both an integer constant and a use in production code.
use super::{files::Pair, observations::private, Item, Kind, Source};
use proc_macro2::{Delimiter, TokenStream, TokenTree as T};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
struct Limits {
    // Leave ambiguous declarations out, including cfg variants and shadowing.
    seconds: BTreeMap<String, Option<u64>>,
    used: BTreeSet<String>,
}

fn symbol(token: &T, c: char) -> bool {
    matches!(token, T::Punct(p) if p.as_char() == c)
}

// Only accept a complete literal or product. A function, a suffix, a partial
// expression, or an overflow cannot establish a number of seconds.
fn seconds(expr: &[T]) -> Option<u64> {
    let mut product = 1u64;
    let mut tokens = expr.iter();
    loop {
        let T::Literal(value) = tokens.next()? else {
            return None;
        };
        product = product.checked_mul(value.to_string().replace('_', "").parse::<u64>().ok()?)?;
        match tokens.next()? {
            end if symbol(end, ';') => {
                return (1..=31_536_000).contains(&product).then_some(product)
            }
            op if symbol(op, '*') => {}
            _ => return None,
        }
    }
}

fn timing_operand(before: &[T], after: &[T]) -> bool {
    if matches!(before.last(), Some(t) if symbol(t, ':') || symbol(t, '.')) {
        return false;
    }
    if matches!(before.last(), Some(t) if symbol(t, '<'))
        && matches!(after.first(), Some(t) if symbol(t, '>') || symbol(t, ','))
    {
        return false; // A const generic argument, not a comparison.
    }
    let op = |t: &T| matches!(t, T::Punct(p) if matches!(p.as_char(), '<' | '>' | '+' | '-'));
    before.last().is_some_and(op)
        || matches!(before, [.., cmp, eq] if op(cmp) && symbol(eq, '='))
        || after.first().is_some_and(op)
}

fn test_attribute(attr: TokenStream) -> bool {
    let mut work = vec![attr];
    while let Some(tokens) = work.pop() {
        for token in tokens {
            match token {
                T::Ident(i) if i == "test" => return true,
                T::Group(group) => work.push(group.stream()),
                _ => {}
            }
        }
    }
    false
}

fn limits(code: &str) -> Option<Limits> {
    let mut result = Limits::default();
    if !code.contains("_SECS") {
        return Some(result);
    }
    let mut work = vec![(code.parse::<TokenStream>().ok()?, true)];
    while let Some((body, root)) = work.pop() {
        let tokens = body.into_iter().collect::<Vec<_>>();
        for (i, token) in tokens.iter().enumerate() {
            if let T::Group(group) = token {
                let prev = tokens[..i].last();
                if group.delimiter() == Delimiter::Bracket && prev.is_some_and(|t| symbol(t, '#')) {
                    // Stop at a test section rather than use its assertions as production evidence.
                    if test_attribute(group.stream()) {
                        break;
                    }
                } else if !prev.is_some_and(|t| symbol(t, '!'))
                    && !matches!(&tokens[..i], [.., T::Ident(mac), bang, T::Ident(_)]
                        if mac == "macro_rules" && symbol(bang, '!'))
                {
                    work.push((group.stream(), false));
                }
                continue;
            }
            let T::Ident(id) = token else { continue };
            let name = id.to_string();
            if !name.ends_with("_SECS")
                || name.len() > 64
                || private(&name)
                || !name.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')
            {
                continue;
            }
            let tail = &tokens[i + 1..];
            if matches!(tokens[..i].last(), Some(T::Ident(kw)) if kw == "const") {
                let value = match tail {
                    [colon, T::Ident(_), eq, expr @ ..]
                        if root && symbol(colon, ':') && symbol(eq, '=') =>
                    {
                        seconds(expr)
                    }
                    _ => None,
                };
                result
                    .seconds
                    .entry(name)
                    .and_modify(|s| *s = None)
                    .or_insert(value);
            } else if timing_operand(&tokens[..i], tail) {
                result.used.insert(name);
            }
        }
    }
    Some(result)
}

// No source text is stored. Only show a line number if its role is unambiguous.
fn evidence(file: &Pair, key: &str, detail: String, declaration: bool) -> Source {
    let mut lines = file.new.lines().enumerate().filter(|(_, line)| {
        if !line.contains(key) {
            return false;
        }
        let words: Vec<_> = line
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .filter(|s| !s.is_empty())
            .collect();
        if declaration {
            words.windows(2).any(|pair| pair == ["const", key])
        } else {
            !line.contains("const ") && line.contains(['<', '>', '+', '-']) && words.contains(&key)
        }
    });
    let line = lines
        .next()
        .map(|(i, _)| i + 1)
        .filter(|_| lines.next().is_none());
    Source {
        path: file.path.clone(),
        line,
        detail,
    }
}

fn interval(n: u64) -> String {
    if n.is_multiple_of(3600) {
        format!("{} 小时", n / 3600)
    } else if n.is_multiple_of(60) {
        format!("{} 分钟", n / 60)
    } else {
        format!("{n} 秒")
    }
}

pub(super) fn timing(file: &Pair, out: &mut Vec<Item>) {
    if !file.new.contains("_SECS") {
        return;
    }
    let (Some(old), Some(new)) = (limits(&file.old), limits(&file.new)) else {
        return;
    };
    for (key, value) in new.seconds {
        let Some(value) = value else { continue };
        let previous = old.seconds.get(&key).copied().flatten();
        if previous == Some(value) || !new.used.contains(&key) {
            continue;
        }
        let (label, impact, check) = if key.contains("DEDUP") {
            ("去重时间", "短时间内重复收到同一内容时，你可能只看到一次记录。",
             "用同一份测试数据分别在时间范围内和过期后重放，检查第二次是否先被合并、过期后再单独出现。")
        } else if key.contains("COOLDOWN") {
            (
                "冷却时间",
                "刚处理过同一类操作后，下一次触发可能需要等待。",
                "在冷却结束前后各触发一次相同操作，检查只有仍在冷却时才会受限。",
            )
        } else if key.contains("TTL") {
            (
                "暂存有效期",
                "超时后，暂存内容可能不再保留。",
                "用测试时钟分别模拟到期前和到期后，检查暂存内容何时被清理。",
            )
        } else {
            continue;
        };
        let delay = interval(value);
        let title = match previous {
            Some(v) => format!("{label}从 {}改为 {delay}", interval(v)),
            None => format!("{label}设为 {delay}"),
        };
        out.push(Item {
            kind: Kind::Timing,
            title,
            impact: impact.into(),
            check: check.into(),
            sources: vec![
                evidence(file, &key, format!("{key} · {delay}"), true),
                evidence(file, &key, "使用该值计算时间范围".into(), false),
            ],
        });
    }
}
