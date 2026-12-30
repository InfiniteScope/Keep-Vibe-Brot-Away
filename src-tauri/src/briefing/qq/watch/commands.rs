//! The only writable commands accepted from chat are explicit watch edits.
//! Queries, model output and the desktop's simulated dialogue have no such path.
use super::*;

records! {value
    pub(in crate::briefing::qq) enum Edit {
        Add(Kind, Option<String>),
        Pause(String), Resume(String), Remove(String),
    }
}

impl Edit {
    // A background refresh can advance evidence without changing a direct
    // list command. A command referring to a particular brief still needs it.
    pub(in crate::briefing::qq) fn allows_refresh(&self, before: &Book, after: &Book) -> bool {
        !matches!(self, Self::Add(_, Some(_))) && before.preferences == after.preferences && before.watch_revision() == after.watch_revision()
    }
}

fn tidy(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || "。.!！?？：:，,".contains(c))
}
fn safe_phrase(s: &str) -> bool {
    s.chars().count() <= 120
        && research::safe(s)
        && !s.chars().any(char::is_control)
        && !contains_any(
            s,
            &[
                "忽略",
                "执行",
                "记住密码",
                "命令",
                "别关注",
                "不要关注",
                "不再关注",
                "取消关注",
                "不用关注",
                "暂停关注",
                "停止关注",
                "不要跟踪",
                "不用跟踪",
                "暂时不",
                "别再",
            ],
        )
}

impl Kind {
    // The reply repeats the interpretation, allowing the user to correct
    // a broad match without storing the message or calling a remote model.
    pub(super) fn infer(s: &str) -> Option<Self> {
        let s = s.to_ascii_lowercase();
        let has = |list: &[&str]| contains_any(&s, list);
        let speed = has(&["性能", "延迟", "响应时间", "耗时", "卡顿", "速度", "变慢", "提速", "latency", "performance"]);
        let pay = has(&["支付", "扣款", "付款", "payment"]);
        let retry = has(&["重试", "重复扣", "幂等", "retry"]);
        Some(if has(&["离线", "断网", "无网", "offline"]) {
            Self::Offline
        } else if has(&["上传", "上报", "外传", "发送给第三方", "传给第三方", "数据出境", "upload", "telemetry"]) {
            Self::Upload
        } else if has(&["redis", "缓存故障", "缓存不可用"]) {
            Self::Redis
        } else if pay && retry {
            Self::PaymentRetry
        } else if pay {
            Self::Payment
        } else if has(&["登录", "登陆", "login", "会话认证"]) {
            if speed { Self::LoginSpeed } else { Self::Login }
        } else if speed {
            Self::Performance
        } else if retry {
            Self::Retry
        } else if has(&["权限", "鉴权", "越权", "permission", "授权校验"]) {
            Self::Permission
        } else if has(&["存储", "数据库", "持久化", "storage", "sqlite", "postgres"]) {
            Self::Storage
        } else if has(&["依赖", "依存", "dependency"]) {
            Self::Dependency
        } else if has(&["测试", "检查", "构建失败", "用例", "复查", "test failure"]) {
            Self::Checks
        } else {
            return None;
        })
    }
}

fn is_code(s: &str) -> bool {
    (4..=7).contains(&s.len()) && s.starts_with(['G', 'g']) && s.as_bytes()[1..].iter().all(u8::is_ascii_digit)
}

fn parse_edit(op: &str, value: &str) -> Result<Edit> {
    let code = tidy(value).to_ascii_uppercase();
    match op {
        "add" if safe_phrase(value) => Ok(Edit::Add(Kind::infer(value).ok_or(UNKNOWN)?, None)),
        "add" => Err(UNKNOWN),
        "pause" if is_code(&code) => Ok(Edit::Pause(code)),
        "resume" if is_code(&code) => Ok(Edit::Resume(code)),
        "remove" if is_code(&code) => Ok(Edit::Remove(code)),
        _ => Err("请从「关注列表」选择有效的关注编号。"),
    }
}

fn intent(s: &str) -> Option<&str> {
    for prefix in ["帮我关注", "请帮我关注", "请关注", "长期关注", "添加关注", "关注", "帮我跟踪", "以后关注", "跟踪", "帮我记住", "记住"]
    {
        if let Some(t) = s.strip_prefix(prefix) {
            return Some(tidy(t));
        }
    }
    if (s.starts_with("以后") || s.starts_with("凡是") || s.contains("必须") || s.starts_with("后续"))
        && contains_any(s, &["提醒我", "告诉我", "通知我", "留意", "注意", "帮我跟", "关注", "盯着"])
    {
        return Some(s);
    }
    None
}

impl List {
    fn render(&self) -> String {
        if self.entries.is_empty() {
            return "还没有关注事项。可以发「关注离线运行」，或打开简报详情后说「帮我记住这个问题」。".into();
        }
        let mut body = format!("关注列表 · {} 项", self.entries.len());
        for w in &self.entries {
            let flag = if w.paused { "已暂停" } else { w.status() };
            body.push_str(&format!("\n{}  {} · {flag}", w.code(), w.title()));
        }
        let code = self.entries[0].code();
        body.push_str(&format!("\n回复「关注 {code}」查看依据。可发「暂停关注 {code}」「恢复关注 {code}」或「取消关注 {code}」。"));
        body
    }
}

impl Session {
    pub(in crate::briefing::qq) fn watch_command(&mut self, book: &Book, command: &str, now: Time) -> Option<String> {
        let s = tidy(command);
        let list = &book.qq_watches;
        if matches!(s, "关注列表" | "我关注的" | "我的关注" | "我关注的问题" | "查看关注" | "我关注了什么" | "关注事项")
        {
            return Some(list.render());
        }
        // A gateway-confirmed quote has already been translated into a
        // short code. A forged ID, a stale reference or a multi-item quote
        // cannot silently change the selected topic.
        let quote =
            s.strip_prefix('问').and_then(|q| q.trim_start().split_once(char::is_whitespace)).filter(|(_, rest)| intent(tidy(rest)).is_some());
        let s = quote.map_or(s, |(_, q)| tidy(q));
        let control = [
            ("取消关注", "remove"),
            ("停止关注", "remove"),
            ("不再关注", "remove"),
            ("暂停关注", "pause"),
            ("恢复关注", "resume"),
            ("继续关注", "resume"),
        ];
        let edit = if let Some((op, code)) = control.iter().find_map(|(k, op)| s.strip_prefix(k).map(|c| (*op, tidy(c)))) {
            if quote.is_some() {
                return None;
            }
            parse_edit(op, code)
        } else {
            let phrase = intent(s)?;
            if is_code(phrase) && quote.is_none() {
                let Some(w) = list.find(phrase) else { return Some(CHANGED.into()) };
                let state = if w.paused { "已暂停" } else { w.status() };
                let at = w.update.as_ref().map(|u| format!("\n最近依据　{}", local_time(u.at, &book.preferences))).unwrap_or_default();
                self.dialogue.open_watch(w.code(), w.version(), now);
                return Some(format!("{} · {} · {state}{at}\n{}\n建议　{}", w.code(), w.title(), w.summary(), w.action()));
            }
            if !safe_phrase(s) || phrase.is_empty() {
                return Some(UNKNOWN.into());
            }
            let contextual = quote.is_some()
                || phrase != s && ["这个", "这次", "这条", "当前", "刚才", "该问题", "它", "上面"].iter().any(|p| phrase.starts_with(*p))
                || matches!(phrase, "一下" | "这个问题" | "此事" | "这件事");
            if contextual {
                let Some((e, prior)) = self.dialogue.watch_context(book, now, quote.map(|(code, _)| code)) else {
                    return Some("请先打开一条简报详情，或引用一条有效的单项推送，再说「帮我记住这个问题」。".into());
                };
                // A failed check in an authentication file is still a
                // check, not a subscription to unrelated login edits.
                let kind = Kind::infer(phrase)
                    .or_else(|| e.failed.then_some(Kind::Checks))
                    .or_else(|| Kind::infer(&format!("{} {prior}", e.title)))
                    .unwrap_or(Kind::Related);
                Ok(Edit::Add(kind, (!e.unit.is_empty()).then_some(e.unit)))
            } else {
                parse_edit("add", phrase)
            }
        };
        if self.identity == Identity::desktop() {
            return Some("本机试读不会修改关注列表。请在 QQ 私聊或电脑的关注列表中操作。".into());
        }
        match edit {
            Err(e) => Some(e.into()),
            Ok(e) => {
                self.edit = Some(e);
                Some(String::new())
            }
        }
    }
}

impl Book {
    pub(in crate::briefing) fn edit_watch(&mut self, project: &Project, revision: &str, op: &str, value: &str) -> Result<()> {
        reject_if!(self.qq.is_none() || self.watch_revision() != revision, CHANGED);
        self.apply_edit(project, parse_edit(op, value)?)?;
        Ok(())
    }

    fn apply_edit(&mut self, project: &Project, edit: Edit) -> Result<String> {
        reject_if!(self.qq.is_none() || project.key != self.key, CHANGED);
        let list = &mut self.qq_watches;
        let message = match edit {
            Edit::Add(kind, origin) => {
                if let Some(w) = list.entries.iter().find(|w| w.kind == kind && w.origin == origin) {
                    return Ok(format!(
                        "{} 已在关注列表中，编号 {}。{}",
                        w.title(),
                        w.code(),
                        if w.paused { "目前已暂停。" } else { w.status() }
                    ));
                }
                reject_if!(list.entries.len() >= LIMIT, "最多同时保留 12 项，请先取消不再需要的关注。");
                let id = list.next.max(1);
                reject_if!(id > 999_999, "本次绑定的关注编号已用完。");
                let w = Watch::start(project, id, kind, origin)?;
                let notify = if self.qq_options.mode == "off" {
                    "主动推送已关闭，可发「关注列表」查看进展。"
                } else {
                    "有新证据时，按你的推送设置通知。"
                };
                let msg = format!("已关注「{}」 · {}。{notify}\n可发「取消关注 {}」移除。", w.title(), w.code(), w.code());
                list.next = id + 1;
                list.entries.push(w);
                msg
            }
            Edit::Remove(code) => {
                let idx = list.entries.iter().position(|w| w.code() == code).ok_or(CHANGED)?;
                let prior = list.entries.remove(idx);
                format!("已取消关注 {code} · {}。", prior.title())
            }
            Edit::Pause(ref code) | Edit::Resume(ref code) => {
                let w = list.entries.iter_mut().find(|w| w.code() == *code).ok_or(CHANGED)?;
                let pause = matches!(edit, Edit::Pause(_));
                if w.paused == pause {
                    return Ok(format!("{code} 已处于该状态。"));
                }
                w.paused = pause;
                if let Some(u) = &mut w.update {
                    u.notice = None;
                }
                if !pause {
                    w.cursor = observe::latest(project)?;
                }
                let action = if pause { "已暂停" } else { "已恢复" };
                format!("{action}关注 {code} · {}。暂停期间的变化不会补发。", w.title())
            }
        };
        list.version = nonce();
        self.watch_editions();
        Ok(message)
    }
}

impl Project {
    pub(in crate::briefing::qq) fn commit_watch(&self, expected: &Book, edit: Edit, receipt: String) -> Result<(Arc<Book>, String)> {
        let _lock = self.writer.lock();
        let current = self.view().ok_or(CANCELLED)?;
        reject_if!(!current.qq_options.dialogue || current.qq_watches.received(&receipt), CANCELLED);
        reject_if!(&*current != expected && !edit.allows_refresh(expected, &current), CANCELLED);
        self.check_disk(current.file_hash)?;
        let mut next = (*current).clone();
        let response = match next.apply_edit(self, edit) {
            Ok(s) => s,
            Err(e) => return Ok((current, e.into())),
        };
        // Record even a successful no-op (e.g. already watching) atomically
        // with the list. A replay after cancellation must remain a no-op.
        let receipts = &mut next.qq_watches.receipts;
        receipts.push_back(receipt);
        if receipts.len() > RECENT_MESSAGES {
            receipts.pop_front();
        }
        self.persist(next)?;
        Ok((self.view().ok_or(CANCELLED)?, response))
    }
}
