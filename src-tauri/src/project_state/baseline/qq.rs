//! One real capability traced from a published usage description through
//! private OneBot calls and test declarations. Never claim delivery or a
//! successful permission check from a definition.
use super::*;
use proc_macro2::{Delimiter, TokenStream, TokenTree};

// Match method calls, ignoring comments, string examples, macros and test modules.
// Resolving whether the call is reachable still needs a human check.
fn calls(stream: TokenStream, method: &str, depth: usize) -> bool {
    if depth == 0 {
        return false;
    }
    let (mut dot, mut bang, mut skip) = (false, false, false);
    let mut it = stream.into_iter().peekable();
    while let Some(t) = it.next() {
        match &t {
            TokenTree::Ident(name) if dot && !skip => {
                if let Some(TokenTree::Group(args)) = it.peek()
                    && args.delimiter() == Delimiter::Parenthesis
                {
                    if name == method {
                        return true;
                    }
                    if name == "call"
                        && let Some(TokenTree::Literal(lit)) = args.stream().into_iter().next()
                        && lit.to_string() == format!("\"{method}\"")
                    {
                        return true;
                    }
                }
            }
            TokenTree::Group(g) if g.delimiter() == Delimiter::Bracket => {
                let attr = g.stream().to_string();
                skip |= matches!(attr.as_str(), "test" | "tokio :: test" | "cfg (test)");
            }
            TokenTree::Group(g) => {
                if !skip && !bang && calls(g.stream(), method, depth - 1) {
                    return true;
                }
                if g.delimiter() == Delimiter::Brace {
                    skip = false
                }
            }
            TokenTree::Punct(p) if p.as_char() == ';' => skip = false,
            _ => {}
        }
        dot = matches!(&t, TokenTree::Punct(p) if p.as_char() == '.');
        bang = matches!(&t, TokenTree::Punct(p) if p.as_char() == '!');
    }
    false
}

fn send(f: &Source, method: &str) -> bool {
    f.text.contains(method) && f.text.parse::<TokenStream>().is_ok_and(|stream| calls(stream, method, 48))
}

fn document(cap: &mut Capability, f: &Source) {
    if !f.text.contains("QQ 私聊") || !f.text.contains("简报") || !f.text.contains("好友") {
        return;
    }
    let mut section = false;
    let (mut query, mut limited, mut bridge) = (None, None, false);
    for (n, line) in prose_lines(&f.text) {
        if line.starts_with('#') {
            section = line.trim_start_matches('#').trim() == "QQ 私聊";
            continue;
        }
        if (!section && !line.contains("QQ 私聊"))
            || contains_any(line, &["不支持", "不提供", "无法", "不能", "不可", "尚未", "计划", "暂未", "例如", "示例"])
        {
            continue;
        }
        if line.contains("好友") && line.contains("简报") && contains_any(line, &["读取", "查询", "查看", "最近简报"]) {
            query = Some(n);
        }
        if line.contains("不主动推送") && line.contains("只回复已确认好友") {
            limited = Some(n);
        }
        bridge |= line.contains("NapCat") && line.contains("OneBot");
    }
    let Some(n) = query else { return };
    if let Some(l) = limited {
        cap.cite("document", &f.path, Some(l), "文档限定已确认好友，按需回复");
        cap.facet("private-doc", "文档限定已确认好友的纯文字请求，不主动推送");
    } else if !cap.evidence.iter().any(|e| e.kind == "document") {
        cap.cite("document", &f.path, Some(n), "文档提及从 QQ 私聊读取简报");
    }
    if bridge {
        cap.needs("NapCat");
        cap.needs("OneBot");
    }
}

fn details(cap: &mut Capability, f: &Source) {
    let defines = f.text.lines().any(|l| l.trim_start().starts_with("fn detail_index("));
    if !defines || !f.text.contains("detail_index(command)") || !f.text.contains("strip_prefix(\"详情\")") {
        return;
    }
    if f.text.contains("'０'..='９'") && f.text.contains("checked_sub(1)") {
        cap.cite("implementation", &f.path, f.line("'０'..='９'"), "详情编号解析分支");
        cap.facet("fullwidth", "详情编号有全角数字解析分支");
    }
    if f.text.contains("| \"重发本页\"") && f.text.contains("catalogue.offset") {
        cap.cite("implementation", &f.path, f.line("| \"重发本页\""), "重发目录指令");
        cap.facet("resend", "目录接受重发本页指令");
    }
}

// Test names drift. Require the relevant assertions together in one
// test body. Ignore comments, prose examples and unrelated test files.
fn test(cap: &mut Capability, f: &Source) {
    if !f.path.ends_with(".rs") || (!f.text.contains("重发本页") && !f.text.contains("DisableQq")) {
        return;
    }
    let Ok(stream) = f.text.parse::<TokenStream>() else { return };
    let (mut enabled, mut name, mut function) = (false, None, false);
    for token in stream {
        match token {
            TokenTree::Group(g) if g.delimiter() == Delimiter::Bracket => {
                enabled = matches!(g.stream().to_string().as_str(), "test" | "tokio :: test");
            }
            TokenTree::Ident(id) if enabled => {
                if function {
                    name = Some(id.to_string())
                }
                function = id == "fn";
            }
            TokenTree::Group(g) if g.delimiter() == Delimiter::Brace => {
                enabled = false;
                function = false;
                let Some(case) = name.take() else { continue };
                let body = g.stream().to_string();
                let line = f.line(&format!("fn {case}("));
                if body.contains("assert_eq !")
                    && body.contains("DisableQq")
                    && body.contains("CANCELLED")
                    && body.contains("REFRESH")
                    && body.contains("详情")
                {
                    cap.cite("test", &f.path, line, "改绑时排队的旧详情与旧编号");
                    cap.facet("rebind-test", "有改绑后旧编号失效的测试声明");
                }
                if body.contains("重发本页") && body.contains("下一页") && body.contains("简报详情") && body.contains("assert_eq !")
                {
                    cap.cite("test", &f.path, line, "漏收后重发与目录编号");
                    cap.facet("resend-test", "有重发目录与详情编号的测试声明");
                }
            }
            _ => {}
        }
    }
}

pub(super) fn describe(files: &[Source]) -> Capability {
    let mut cap = Capability {
        id: "qq-private".into(),
        name: "QQ 私聊读取".into(),
        purpose: "在 QQ 好友私聊中查询项目简报和详情。".into(),
        input: "好友发来的纯文字查询和详情编号".into(),
        output: "当前项目的简报目录或详情回复".into(),
        boundary: "只有文档声明，尚未定位到私聊发送实现。".into(),
        next: "让好友甲的详情请求排队，改绑乙后再放行。核对甲收不到旧回复，乙也不能沿用甲的编号。".into(),
        ..Default::default()
    };
    let mut outbound = false;
    let mut guarded = false;
    for f in files {
        if f.test() {
            test(&mut cap, f);
            continue;
        }
        if f.name().ends_with(".md") {
            document(&mut cap, f);
            continue;
        }
        if f.name().ends_with(".vue")
            && f.text.contains("配对码还剩")
            && f.text.contains("{{ countdown }}")
            && f.text.contains("deadline - Date.now()")
        {
            cap.cite("implementation", &f.path, f.line("配对码还剩"), "配对码剩余时间显示");
            cap.facet("countdown", "配对页显示剩余时间");
        }
        if !f.name().ends_with(".rs") {
            continue;
        }
        details(&mut cap, f);
        if send(f, "send_private_msg") {
            outbound = true;
            cap.cite("implementation", &f.path, f.line(".call(\"send_private_msg\""), "OneBot 私聊发送入口");
            cap.needs("OneBot");
            if review::private_recipient(&f.path, &f.text) {
                guarded = true;
                cap.cite("implementation", &f.path, f.line("self.owner !="), "发送前重新核对绑定好友");
                cap.facet("recipient", "定位到收信筛选和发送前的绑定好友校验");
            }
        }
        if send(f, "send_group_msg") {
            cap.cite("implementation", &f.path, f.line("send_group_msg"), "另有群聊发送调用，需核对关联范围");
            cap.facet("group-delivery", "发现群聊发送调用，需核对是否也会发送项目简报");
        }
    }
    let declared = cap.evidence.iter().any(|e| e.kind == "document");
    if !(declared || outbound && cap.facets.contains_key("fullwidth")) {
        return Capability::default();
    }
    if outbound {
        cap.boundary = if guarded {
            "已定位绑定好友校验。运行时需要电脑和机器人在线，接口回执不能证明手机已收到。"
        } else {
            "已定位私聊发送入口。尚未核实发送前的好友校验和手机实际收件情况。"
        }
        .into();
    } else {
        cap.purpose = "文档提到好友可以通过 QQ 私聊查询简报。".into();
        cap.input = "好友的私聊请求".into();
        cap.output = "文档中提到的简报".into();
        cap.next = "先找接收私信和发送回复的入口，核实哪些好友有权读取。".into();
    }
    if cap.facets.contains_key("group-delivery") {
        cap.next = "先核对群聊发送调用的上游。确认它能否读取简报，再对照好友私聊范围做决定。".into();
    }
    cap
}
