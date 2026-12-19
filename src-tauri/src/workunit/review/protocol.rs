//! Positive, syntactic evidence for delivery boundaries. A command name or a
//! test fixture cannot establish a guard. Compare both revisions and ignore
//! test-only modules, strings, macros and unrecognised implementations.
use super::*;

fn contains(body: Tokens, matches: impl Fn(Tokens) -> bool) -> bool {
    (0..body.len()).any(|pos| matches(&body[pos..]))
}

// Only compare the guard when the same recipient really reaches the send
// call. A look-alike JSON example in the same method is insufficient.
fn receiver(body: Tokens) -> Option<bool> {
    let (index, param) = body
        .windows(7)
        .enumerate()
        .filter_map(|(i, w)| match w {
            [
                Id("let"),
                Id(param),
                P('='),
                Id("json"),
                P('!'),
                Par([Block([Lit("\"user_id\""), P(':'), Id("incoming"), P('.'), Id("user"), P(','), ..])]),
                P(';'),
            ] => Some((i, *param)),
            _ => None,
        })
        .exactly_one()
        .ok()?;
    let after = &body[index + 7..];
    let send = after.windows(4).position(|w| {
        matches!(w,
        [Id("self"),P('.'),Id("call"),Par([Lit("\"send_private_msg\""),P(','), Id(name)])] if *name == param)
    })?;
    return_if!(after[..send].iter().any(|t| matches!(t, Id(name) if *name == param)), None);
    Some(body[..index].windows(3).any(|w| {
        matches!(
            w,
            [
                Id("reject_if"),
                P('!'),
                Par([
                    Id("self"),
                    P('.'),
                    Id("owner"),
                    P('!'),
                    P('='),
                    Id("Some"),
                    Par([Id("incoming"), P('.'), Id("user")]),
                    P('|'),
                    P('|'),
                    ..
                ])
            ]
        )
    }))
}

fn receipt(body: Tokens) -> bool {
    let cloned = body.windows(11).position(|w| {
        matches!(w, [Id("let"), Id("mut"), Id("next"), P('='), Id("self"), P('.'), Id("session"), P('.'), Id("clone"), Par([]), P(';')])
    });
    let Some(i) = cloned else { return false };
    let rest = &body[i + 11..];
    let sent = rest.windows(12).position(|w| {
        matches!(w,
        [Id("if"), Id("let"), Id("Err"), Par(_), P('='), Id("client"), P('.'), Id("reply"), Par(_), P('.'), Id("await"), Block(err)]
            if matches!(*err, [.., Id("continue"), P(';')]))
    });
    let Some(j) = sent else { return false };
    let update = |w: Tokens| matches!(w, [Id("self"), P('.'), Id("session"), P('='), ..]);
    contains(&rest[..j], |w| matches!(w, [Id("next"), P('.'), Id("reply"), Par(_), ..]))
        && !contains(&rest[..j], update)
        && matches!(&rest[j + 12..], [Id("self"), P('.'), Id("session"), P('='), Id("next"), P(';'), ..])
}

fn facts(root: Tokens) -> BTreeSet<Kind> {
    let mut found = BTreeSet::new();
    for (pos, window) in root.windows(3).enumerate() {
        let [Id("impl"), Id(_), Block(implementation)] = window else { continue };
        if matches!(&root[..pos], [.., P('#'), Bracket([Id("cfg" | "cfg_attr"), ..])]) {
            continue;
        }
        let mut recipient = None;
        let mut inbound = false;
        for (index, t) in implementation.iter().enumerate() {
            let Block(body) = t else { continue };
            let start = implementation[..index].iter().rposition(|token| matches!(token, Block(_) | P(';'))).map_or(0, |n| n + 1);
            let declaration = &implementation[start..index];
            if declaration.iter().any(|t| matches!(t, P('#' | '!'))) {
                continue;
            }
            let Some(name) = declaration.windows(3).find_map(|w| match w {
                [Id("fn"), Id(name), Par(_)] => Some(*name),
                _ => None,
            }) else {
                continue;
            };
            if name == "reply" {
                recipient = receiver(body);
            }
            if name == "accept" {
                inbound |= contains(body, |w| {
                    matches!(w, [Id("filter"), Par(filter), ..] if
                    contains(filter, |f| matches!(f, [Id("self"), P('.'), Id("owner"), P('.'), Id("is_none_or"),
                        Par([P('|'), Id("owner"), P('|'), Id("owner"), P('='), P('='), Id("m"), P('.'), Id("user")]), ..])))
                });
            }
            if !contains(body, |w| matches!(w, [Id("OneBot"), P(':'), P(':'), Id("connect"), Par(_), ..])) {
                continue;
            }
            if contains(body, |w| {
                matches!(
                    w,
                    [
                        Id("reject_if"),
                        P('!'),
                        Par([
                            Id("client"),
                            P('.'),
                            Id("bot"),
                            P('!'),
                            P('='),
                            Id("self"),
                            P('.'),
                            Id("credentials"),
                            P('.'),
                            Id("bot"),
                            P(','),
                            ..
                        ]),
                        ..
                    ]
                )
            }) {
                found.insert(Kind::AccountSwitch);
            }
            if contains(body, |w| matches!(w, [Id("loop"), Block(inner), ..] if receipt(inner))) {
                found.insert(Kind::ReplyOrder);
            }
        }
        if let Some(guarded) = recipient
            && inbound
        {
            found.insert(if guarded { Kind::PrivateRecipient } else { Kind::RecipientRecheck });
        }
    }
    found
}

pub(super) fn inspect(file: &Pair, out: &mut Vec<Item>, old: Tokens, new: Tokens) {
    if !file.new.contains("send_private_msg") && !file.new.contains("OneBot") {
        return;
    }
    if file.path.rsplit('/').any(|p| matches!(p, "tests" | "tests.rs" | "fixtures" | "examples")) {
        return;
    }
    let old = facts(old);
    for &kind in facts(new).difference(&old) {
        let sources = match kind {
            Kind::RecipientRecheck if old.contains(&Kind::PrivateRecipient) => {
                vec![file.source("send_private_msg", "同一私聊发送调用仍在，原收件人校验已变化")]
            }
            Kind::PrivateRecipient => {
                vec![file.source("owner == m.user", "筛选绑定好友的消息"), file.source("self.owner !=", "发送前再次检查收件人")]
            }
            Kind::AccountSwitch => vec![file.source("client.bot !=", "比较当前登录账号和项目绑定的机器人号")],
            Kind::ReplyOrder => {
                vec![file.source("client.reply(", "回复失败会跳过本次更新"), file.source("self.session = next", "成功分支才保存新目录")]
            }
            _ => continue,
        };
        let (title, impact, check) = kind.guide();
        out.push(finding!(kind, title, impact, check => sources));
    }
}
