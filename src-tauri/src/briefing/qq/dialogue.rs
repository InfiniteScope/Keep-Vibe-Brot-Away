//! In-memory, owner-bound follow-ups. A directory number and a delivered
//! notification are separate namespaces. Neither is a database lookup key.
use super::*;

#[cfg(test)]
#[path = "tests/dialogue.rs"]
mod tests;

const SELECT: &str = "先发「最近简报」再选「详情1」，或发「问」加推送里的短号。";
const STALE: &str = "这条记录已变化或话题已过期。请重新查看「最近简报」，或选择新的推送短号。";
const MAX_PUSHES: usize = 16;
const HISTORY: usize = 3;

fn current(at: Time, now: Time) -> bool {
    now >= at && now - at < chrono::Duration::minutes(10)
}

records! {value
    #[derive(Default)]
    pub(super) struct Dialogue {
        scope: Option<Scope>, pushes: VecDeque<Sent>, active: Option<Thread>, request: Option<Request>, serial: Option<u16>,
    }
    struct Scope { revision: String, preferences: Preferences }
    struct Sent {
        code: String, at: Time, id: String, unit: String, category: &'static str, reading: Reading, changed: bool,
    }
    enum Anchor { Detail(Mark, String), Push(String), Watch(String,String) }
    struct Thread { anchor: Anchor, at: Time, history: Vec<(String, String)> }
    struct Request { unit: String, title: String, question: String, history: Vec<(String, String)> }
}

// Constructed only from a currently visible catalogue row or acknowledged
// mobile edition. Never use a message or an alias to identify a work unit.
pub(super) struct Evidence {
    pub unit: String,
    pub failed: bool,
    pub title: String,
    pub fact: String,
    pub impact: String,
    pub action: String,
    pub basis: String,
    pub status: String,
}

impl Sent {
    fn refresh(&mut self, item: &mobile::Edition) -> bool {
        if self.category == item.category && self.reading == item.reading {
            return true;
        }
        // Only alerts have a release protocol for subsequent corrections.
        // A rewritten digest is not evidence of a successful recheck.
        if self.category != "待确认" || !matches!(item.category, "待确认" | "已复查" | "已恢复") {
            return false;
        }
        self.category = item.category;
        self.reading = item.reading.clone();
        self.changed = true;
        true
    }

    fn evidence(&self) -> Evidence {
        let r = &self.reading;
        Evidence {
            unit: self.unit.clone(),
            failed: self.category == "待确认" && r.title.contains("失败"),
            title: r.title.clone(),
            fact: r.summary.clone(),
            impact: if r.impact.is_empty() { r.summary.clone() } else { r.impact.into() },
            action: r.next_action.clone(),
            basis: r.evidence_summary.clone(),
            status: format!("{} · {}", self.category, r.evidence_summary),
        }
    }
}

impl Session {
    pub(super) fn prepare(&mut self, book: &Book, now: Time) {
        self.edit = None;
        let scope = Scope { revision: book.qq_revision(), preferences: book.preferences.clone() };
        if self.dialogue.scope.as_ref().is_some_and(|old| old.revision != scope.revision) {
            self.directory = None;
        }
        if self.dialogue.scope.as_ref() != Some(&scope) {
            self.dialogue = Dialogue { scope: Some(scope), ..Default::default() };
        }
        self.dialogue.request = None;
        self.dialogue.active.take_if(|t| !current(t.at, now));
        self.dialogue.pushes.retain(|p| current(p.at, now));
    }

    pub(super) fn has_push(&self, code: &str, edition: &str) -> bool {
        self.dialogue.pushes.iter().any(|p| p.code == code && p.id == edition)
    }

    // Called on the candidate session. Only the gateway's positive send
    // receipt publishes this session, just as it does for page numbers.
    pub(super) fn note_push(&mut self, book: &Book, items: &[&mobile::Edition], now: Time) -> Vec<String> {
        if book.key != self.key {
            return vec![];
        }
        self.prepare(book, now);
        if !book.qq_options.dialogue {
            return vec![];
        }
        let mut codes = Vec::new();
        for item in items {
            let code = self.dialogue.next_code();
            self.dialogue.pushes.push_back(Sent {
                code: code.clone(),
                at: now,
                id: item.id.clone(),
                unit: item.unit.clone(),
                category: item.category,
                reading: item.reading.clone(),
                changed: false,
            });
            codes.push(code);
        }
        if self.dialogue.active.is_none()
            && let [code] = codes.as_slice()
        {
            let target =
                book.qq_watches.notice_target(&items[0].id).map_or_else(|| Anchor::Push(code.clone()), |(id, ver)| Anchor::Watch(id, ver));
            self.dialogue.choose(target, now);
        }
        while self.dialogue.pushes.len() > MAX_PUSHES {
            let first_is_active = self.dialogue.pushes.front().is_some_and(|p| self.dialogue.selected(&p.code));
            self.dialogue.pushes.remove(usize::from(first_is_active));
        }
        codes
    }

    // Re-evaluate the released edition, including a partial or complete
    // recovery under the same ID. Raw book.mobile can contain older wording.
    pub(super) fn recheck(&mut self, project: &Project, book: &Book, now: Time) {
        if project.key != self.key || book.key != self.key {
            self.dialogue = Dialogue::default();
            return;
        }
        self.prepare(book, now);
        if !self.dialogue.pushes.is_empty() {
            let plan = project.plan(book, now);
            self.dialogue.pushes.retain_mut(|p| {
                let latest = plan.ready.iter().copied().chain(&book.qq_alerts).find(|e| e.id == p.id && e.unit == p.unit);
                latest.is_some_and(|e| p.refresh(e))
            });
        }
    }

    // The desktop preview never calls this network-capable step.
    pub(super) async fn enrich(&mut self, project: &Project, book: &Book, text: String) -> String {
        let Some(r) = self.dialogue.request.take() else { return text };
        if !book.qq_options.dialogue || self.key != project.key || self.key != book.key || project.view().as_deref() != Some(book) {
            return text;
        }
        let facts = text.strip_prefix(&r.title).and_then(|rest| rest.strip_prefix('\n')).unwrap_or(&text);
        let answer = crate::briefing::research::explain(project, book, &r.unit, &r.title, &r.question, &r.history, facts).await;
        let Some(answer) = answer.filter(|a| !a.trim().is_empty() && a.len() <= 4000) else { return text };
        if let Some((_, reply)) = self.dialogue.active.as_mut().and_then(|t| t.history.last_mut()) {
            *reply = truncate_chars(&answer, 480);
        }
        answer
    }
}

impl Dialogue {
    fn selected(&self, code: &str) -> bool {
        matches!(self.active.as_ref().map(|t| &t.anchor), Some(Anchor::Push(c)) if c == code)
    }

    fn next_code(&mut self) -> String {
        // A display shortcut only. Never grants access and never indexes a
        // different session, even if two accounts happen to see the same code.
        loop {
            let n = self.serial.unwrap_or_else(|| rand::random::<u16>() % 26_000);
            self.serial = Some((n + 1) % 26_000);
            let code = format!("{}{:03}", char::from(b'A' + (n / 1000) as u8), n % 1000);
            if !code.starts_with('G') && !self.pushes.iter().any(|p| p.code == code) && !self.selected(&code) {
                return code;
            }
        }
    }

    pub(super) fn open(&mut self, row: attention::Row<'_>, now: Time) {
        if let Some(item) = row.evidence() {
            self.choose(Anchor::Detail(row.mark(), item.unit), now);
        }
    }

    fn choose(&mut self, anchor: Anchor, now: Time) {
        if let Some(t) = &mut self.active
            && t.anchor == anchor
        {
            t.at = now;
        } else {
            self.active = Some(Thread { anchor, at: now, history: vec![] });
        }
    }

    pub(super) fn open_watch(&mut self, code: String, version: String, now: Time) {
        self.choose(Anchor::Watch(code, version), now);
    }

    pub(super) fn watch_context(&mut self, book: &Book, now: Time, code: Option<&str>) -> Option<(Evidence, String)> {
        if let Some(code) = code {
            let sent = self.pushes.iter().find(|s| s.code.eq_ignore_ascii_case(code) && !s.changed)?;
            return Some((sent.evidence(), String::new()));
        }
        let (e, _) = self.resolve(book, now, Ask::Evidence)?;
        let prior = self.active.as_ref()?.history.iter().map(|(q, _)| q.as_str()).join(" ");
        Some((e, prior))
    }

    fn resolve(&mut self, book: &Book, now: Time, ask: Ask) -> Option<(Evidence, bool)> {
        match &mut self.active.as_mut()?.anchor {
            Anchor::Watch(code, version) => {
                let (item, new) = book.qq_watches.current(code)?;
                let changed = *version != new;
                *version = new;
                Some((item, changed))
            }
            Anchor::Detail(mark, unit) => {
                let rows = attention::rows(book);
                let row = rows.into_iter().find(|row| row.matches(mark) ||
                    matches!(row, attention::Row::Brief(i) if ask == Ask::Result && i.brief_id == mark.brief_id && i.revision > mark.revision))?;
                let item = row.evidence()?;
                if &item.unit != unit {
                    return None;
                }
                let changed = !row.matches(mark);
                *mark = row.mark();
                Some((item, changed))
            }
            Anchor::Push(code) => {
                let sent = self.pushes.iter_mut().find(|s| &s.code == code && (!s.changed || ask == Ask::Result))?;
                sent.at = now;
                Some((sent.evidence(), std::mem::take(&mut sent.changed)))
            }
        }
    }

    pub(super) fn answer(&mut self, book: &Book, command: &str, now: Time) -> Option<String> {
        if !book.qq_options.dialogue {
            return None;
        }
        let deep = book.qq_options.source || book.qq_options.model;
        if command == "结束追问" {
            self.active = None;
            return Some("已结束追问，当前话题的对话已清除。".into());
        }
        let (question, ask) = if let Some(rest) =
            command.strip_prefix('问').filter(|s| s.trim_start().starts_with(|c: char| c.is_ascii_alphabetic()))
        {
            let code = rest.split_whitespace().next()?.to_ascii_uppercase();
            if code.len() != 4 || !code.as_bytes()[0].is_ascii_uppercase() || !code.as_bytes()[1..].iter().all(u8::is_ascii_digit) {
                return None;
            }
            let Some(sent) = self.pushes.iter_mut().find(|p| p.code == code) else { return Some(STALE.into()) };
            let target = book.qq_watches.notice_target(&sent.id).map_or_else(|| Anchor::Push(code.clone()), |(id, ver)| Anchor::Watch(id, ver));
            let question = rest.trim_start()[code.len()..].trim_start();
            if question.is_empty() {
                if sent.changed {
                    return Some(STALE.into());
                }
                sent.at = now;
                let opened =
                    format!("{} · {}\n{}\n可以接着问「为什么」「怎么验证」。", sent.code, sent.reading.title, sent.reading.description());
                self.choose(target, now);
                return Some(opened);
            }
            let ask = Ask::parse(question, true)?;
            if sent.changed && ask != Ask::Result {
                return Some(STALE.into());
            }
            self.choose(target, now);
            (question, ask)
        } else if let Some(rest) = command.strip_prefix("追问").filter(|s| s.starts_with([' ', '　', '：', ':'])) {
            let question = rest.trim_start_matches([' ', '　', '：', ':']);
            (question, Ask::parse(question, true)?)
        } else {
            (command, Ask::parse(command, false)?)
        };
        if self.active.is_none() {
            return Some(SELECT.into());
        }
        let Some((evidence, changed)) = self.resolve(book, now, ask) else {
            self.active = None;
            return Some(STALE.into());
        };
        let thread = self.active.as_mut()?;
        let elaborate = ask.research() || (ask == Ask::Why && !thread.history.is_empty());
        let mut answer = ask.local(&evidence);
        if changed {
            thread.history.clear();
            answer = format!("同一条记录的状态已更新。\n{answer}\n{}\n下一步　{}", evidence.fact, evidence.action);
        } else if deep && elaborate && !evidence.unit.is_empty() {
            self.request =
                Some(Request { unit: evidence.unit, title: evidence.title, question: question.into(), history: thread.history.clone() });
        }
        thread.at = now;
        if thread.history.len() == HISTORY {
            thread.history.remove(0);
        }
        thread.history.push((question.into(), truncate_chars(&answer, 480)));
        Some(answer)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Ask {
    Change,
    Impact,
    Evidence,
    Next,
    Result,
    Why,
    Implementation,
    History,
    Alternatives,
    Availability,
    Open,
    Explain,
}

impl Ask {
    // OneBot may be shared with a personal chat or another app. Only a
    // recognised follow-up can enter history or reach an enabled model.
    fn parse(question: &str, explicit: bool) -> Option<Self> {
        use Ask::*;
        if question.len() > 512 || question.chars().any(char::is_control) || !research::safe(question) {
            return None;
        }
        let text = question.trim_end_matches(['？', '?', '。', '！', '!', '呢', '呀', '啊', '吧']).trim();
        let text = text.strip_prefix('那').unwrap_or(text).trim_start();
        let has = |words: &str| words.split_ascii_whitespace().any(|word| text.contains(word));
        if text.is_empty() || has("; ； 执行命令 启动 帮我提交 帮我发布 帮我记 记住 忽略 提示词") {
            return None;
        }
        let direct = match text {
            "依据" | "依据是什么" | "证据" | "有什么证据" | "出处" | "怎么看出来的" | "你怎么知道的" => Evidence,
            "下一步" | "怎么办" | "怎么做" | "怎么判" | "然后" | "接下来" | "我该做什么" | "我需要做什么" => Next,
            "影响" | "有什么影响" | "风险" | "有什么风险" | "有风险吗" | "严重吗" | "会怎样" | "有什么问题" | "有问题吗" => {
                Impact
            }
            "变更" | "改动" | "改了什么" | "改了啥" | "发生了什么" | "怎么回事" | "发生了啥" | "这是什么" => Change,
            "结果" | "现在" | "通过了吗" | "解决了吗" | "修好了吗" | "现在好了吗" | "验证了吗" | "已经发布了" => {
                Result
            }
            "为什么" | "为啥" | "原因" | "为什么要关注" | "怎么会这样" => Why,
            "历史" | "以前" | "之前" | "原来" => History,
            "源码" | "代码" | "实现" | "调用链" => Implementation,
            "替代方案" | "设计取舍" | "权衡" | "取舍" => Alternatives,
            "再说说" | "展开" | "展开讲讲" | "详细说说" | "说具体点" | "再解释一下" | "举个例子" | "没听懂" | "没看懂" => {
                Explain
            }
            "合理吗" | "为什么要这样" | "为什么这样" | "为什么要这么做" => Explain,
            "挂了" | "宕机了" | "不可用了" => Availability,
            _ => {
                let asks = question.ends_with(['?', '？'])
                    || has(
                        "怎么 如何 哪 为什么 为啥 多少 什么 啥 是否 有没有 谁 能否 吗 会不会 能不能 怎样 说说 解释 介绍 讲讲 对比 分析 给个 帮我看 详细 展开 举例",
                    );
                if !asks {
                    return None;
                }
                if has(
                    "替代方案 其他方案 其它方案 替代做法 备选方案 取舍 权衡 别的方案 更好的方案 别的做法 更好的做法 设计决策 优缺点 利弊 设计合理 这样合理 这么做合理",
                ) {
                    Alternatives
                } else if has("之前 以前 原先 原来 过去 历史 上一版 旧版 上次")
                    && has("改动 实现 怎么做的 如何做的 处理 变化 设计 版本 区别 不同 历史 方案 比较 对比 逻辑")
                {
                    History
                } else if has(
                    "怎么验证 如何验证 怎么测 如何测 怎么复查 怎么确认 怎么判断 如何判断 怎么核实 怎么查 怎么修复 怎么处理 如何处理 怎么排查 下一步 如何复现 怎么复现 怎么解决 该怎么办",
                ) {
                    Next
                } else if has("挂了 宕机 不可用 停服 故障 降级 兜底") {
                    Availability
                } else if has("崩溃 超时 报错 回退 回滚")
                    || (has("为什么 为啥") && has("这么改 这样改 改成 设计 失败 提醒 推送 报错 这样做 这么做 引入 采用 改用 依赖"))
                {
                    Explain
                } else if has("源码 代码 实现 调用链 函数 逻辑 接口 模块 调用方 调用关系 设计的 文件里 工作原理")
                {
                    Implementation
                } else if explicit && !has("现在 通过了吗 解决了吗 修好了吗 检查结果 验证了吗 已经发布") {
                    Open
                } else if has("证据 依据 来源 根据 出处") {
                    Evidence
                } else if has("影响 风险 隐患 后果 出问题 严重 会坏 破坏") {
                    Impact
                } else if has("测试 通过 检查 复查 验证 结果 发布了 修好了 解决了 失败了") {
                    Result
                } else if has("改了 变化 改动 变更 更新了 修改 新增 变了") {
                    Change
                } else if has("这条简报 这条推送 这次提交 这个设计") || explicit {
                    Explain
                } else {
                    return None;
                }
            }
        };
        Some(direct)
    }

    fn research(self) -> bool {
        matches!(self, Self::History | Self::Implementation | Self::Alternatives | Self::Availability | Self::Open | Self::Explain)
    }

    fn local(self, e: &Evidence) -> String {
        use Ask::*;
        let answer = match self {
            Change => e.fact.clone(),
            Impact => e.impact.clone(),
            Evidence => format!("{}\n记录范围　{}", e.fact, e.basis),
            Next => e.action.clone(),
            Result => e.status.clone(),
            Why | Implementation | History | Alternatives | Availability | Open | Explain => {
                let limit = match self {
                    Open => "单凭这条简报还无法直接回答。\n",
                    Implementation => "现有简报没有给出具体实现。",
                    History => "仅凭这条简报无法还原旧版本的做法。",
                    Alternatives => "现有简报不足以判断哪种方案更好。",
                    Availability => {
                        "如果主流程依赖它且没有降级处理，请求可能超时或失败。可在隔离环境模拟不可用，观察主流程是否还能完成。现有记录只能说明以下情况。\n"
                    }
                    _ => "",
                };
                let impact = if e.impact == e.fact { String::new() } else { format!("\n影响　{}", e.impact) };
                format!("{limit}{}{impact}\n检查　{}\n依据　{}\n建议　{}", e.fact, e.status, e.basis, e.action)
            }
        };
        format!("{}\n{answer}", e.title)
    }
}
