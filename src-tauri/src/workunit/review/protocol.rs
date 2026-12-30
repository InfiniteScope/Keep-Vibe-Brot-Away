//! Positive, syntactic evidence for delivery boundaries. A command name or a
//! test fixture cannot establish a guard. Compare both revisions and ignore
//! test-only modules, strings, macros and unrecognised implementations.
use super::*;

fn contains(body: Tokens, matches: impl Fn(Tokens) -> bool) -> bool {
    (0..body.len()).any(|pos| matches(&body[pos..]))
}

// Only compare the guard when the same recipient really reaches the send
// call. A look-alike JSON example in the same method is insufficient.
fn receiver(body: Tokens, bound: bool) -> Option<bool> {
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
            ] if !bound => Some((i, *param)),
            [Id("let"), Id(param), P('='), Id("json"), P('!'), Par([Block([Lit("\"user_id\""), P(':'), Id("owner"), P(','), ..])]), P(';')]
                if bound =>
            {
                Some((i, *param))
            }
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
    if bound {
        // The shared sender has no caller-supplied recipient. Its only
        // binding must be the configured owner. Only the outgoing text
        // validation may intervene before the JSON is constructed.
        let prefix = match &body[..index] {
            [prefix @ .., Id("reject_if"), P('!'), Par([Id("text"), P('.'), Id("is_empty"), Par([]), ..]), P(';')] => prefix,
            prefix => prefix,
        };
        return matches!(
            prefix,
            [.., Id("let"), Id("owner"), P('='), Id("self"), P('.'), Id("owner"), P('.'), Id("ok_or"), Par(_), P('?'), P(';')]
        )
        .then_some(true);
    }
    Some(guarded(&body[..index]))
}

fn guarded(body: Tokens) -> bool {
    body.windows(3).any(|w| {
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
    })
}

fn receipt(body: Tokens, responds: bool) -> bool {
    let cloned = body.windows(11).position(|w| {
        matches!(w, [Id("let"), Id("mut"), Id("next"), P('='), Id("self"), P('.'), Id("session"), P('.'), Id("clone"), Par([]), P(';')])
    });
    let Some(i) = cloned else { return false };
    let rest = &body[i + 11..];
    let update = |w: Tokens| matches!(w, [Id("self"), P('.'), Id("session"), P('='), ..]);
    let sent = (0..rest.len()).find_map(|j| {
        let (err, len) = match &rest[j..] {
            [
                Id("if"),
                Id("let"),
                Id("Err"),
                Par(_),
                P('='),
                Id("client"),
                P('.'),
                Id("reply"),
                Par(_),
                P('.'),
                Id("await"),
                Block(err),
                ..,
            ] => (*err, 12),
            [
                Id("match"),
                Id("client"),
                P('.'),
                Id("reply"),
                Par(_),
                P('.'),
                Id("await"),
                Block(
                    [
                        Id("Ok"),
                        Par([Id("id")]),
                        P('='),
                        P('>'),
                        Id("self"),
                        P('.'),
                        Id("accepted"),
                        Par([Id("id"), P(','), ..]),
                        P(','),
                        Id("Err"),
                        Par(_),
                        P('='),
                        P('>'),
                        Block(err),
                    ],
                ),
                ..,
            ] => (*err, 8),
            _ => return None,
        };
        (matches!(err, [.., Id("continue"), P(';')]) && !contains(err, update)).then_some((j, len))
    });
    let Some((j, len)) = sent else { return false };
    contains(&rest[..j], |w| {
        matches!(w, [Id("next"), P('.'), Id("reply"), Par(_), ..])
            || responds && matches!(w, [Id("self"), P('.'), Id("respond"), Par([P('&'), Id("mut"), Id("next"), P(','), ..]), ..])
    }) && !contains(&rest[..j], update)
        && matches!(&rest[j + len..], [Id("self"), P('.'), Id("session"), P('='), Id("next"), P(';'), ..])
}

fn facts(root: Tokens) -> BTreeSet<Kind> {
    let mut found = BTreeSet::new();
    for (pos, window) in root.windows(3).enumerate() {
        let [Id("impl"), Id(_), Block(implementation)] = window else { continue };
        if matches!(&root[..pos], [.., P('#'), Bracket([Id("cfg" | "cfg_attr"), ..])]) {
            continue;
        }
        let mut recipient = None;
        let mut delegated = None;
        let mut sends_to_owner = false;
        let mut responds = false;
        let mut loops = Vec::new();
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
                recipient = receiver(body, false);
                if let [prefix @ .., Id("self"), P('.'), Id("send_to_owner"), Par([Id("text")]), P('.'), Id("await")] = *body {
                    delegated = Some(guarded(prefix));
                }
            }
            if name == "send_to_owner" {
                sends_to_owner = receiver(body, true).is_some();
            }
            if name == "respond" {
                responds = contains(body, |w| matches!(w, [Id("next"), P('.'), Id("reply"), Par(_), ..]));
            }
            if name == "accept" {
                inbound |= contains(body, |w| {
                    matches!(w, [Id("filter"), Par(filter), ..] if
                    contains(filter, |f| matches!(f, [Id("self"), P('.'), Id("owner"), P('.'), Id("is_none_or"),
                        Par([P('|'), Id("owner"), P('|'), Id("owner"), P('='), P('='), Id("m"), P('.'), Id("user")]), ..]
                        | [Id("self"), P('.'), Id("owner"), P('.'), Id("map_or"),
                        Par([Id("m"),P('.'),Id("reply_to"),P('.'),Id("is_none"),Par([]),P(','),P('|'), Id("owner"), P('|'), Id("owner"), P('='), P('='), Id("m"), P('.'), Id("user")]), ..])))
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
            for w in body.windows(2) {
                if let [Id("loop"), Block(inner)] = w {
                    loops.push(*inner);
                }
            }
        }
        if loops.into_iter().any(|inner| receipt(inner, responds)) {
            found.insert(Kind::ReplyOrder);
        }
        if sends_to_owner {
            recipient = recipient.or(delegated);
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
