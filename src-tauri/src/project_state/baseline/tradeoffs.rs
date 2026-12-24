//! Local, extractive design notes. A proposal is not a decision, and even an
//! accepted design record is not evidence that its contents were implemented.
use super::*;

pub(super) fn record_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let Some(stem) = lower.strip_suffix(".md") else { return false };
    let mut parts = stem.rsplit('/');
    let name = parts.next().unwrap_or_default();
    parts.any(|part| matches!(part, "adr" | "adrs" | "rfc" | "rfcs" | "decisions" | "architecture-decisions" | "architecture-decision-records"))
        || ["adr", "rfc"].iter().any(|p| {
            name.strip_prefix(p)
                .is_some_and(|tail| tail.is_empty() || tail.starts_with(['-', '_', ' ']) || tail.starts_with(|c: char| c.is_ascii_digit()))
        })
}

#[cfg(test)]
mod tests;

fn ignored(s: &str) -> bool {
    const STALE: &[&str] = &[
        "example",
        "examples",
        "tutorial",
        "tutorials",
        "template",
        "templates",
        "sample",
        "samples",
        "roadmap",
        "future",
        "planned",
        "proposal",
        "proposals",
        "proposed",
        "draft",
        "rejected",
        "superseded",
        "obsolete",
        "deprecated",
        "retired",
        "archived",
        "withdrawn",
        "historical",
        "legacy",
        "todo",
        "hypothetical",
    ];
    s.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| STALE.contains(&w))
        || contains_any(s, &["示例", "教程", "样例", "例子", "模板", "未来", "提案", "草案", "草稿", "未采纳", "待定", "历史记录", "后续计划"])
        || contains_any(s, &["已废弃", "已弃用", "已撤销", "被替代", "被取代", "已过时", "已归档", "已拒绝"])
}

fn normalized(raw: &str) -> String {
    let s = documents::item(raw).unwrap_or(raw);
    s.trim_start_matches('#').replace("**", "").trim_matches([' ', '*', '_', '：', ':', '"', '\'']).to_ascii_lowercase()
}

fn approved(s: &str) -> bool {
    let state = s.split(['（', '(', '｜', '|']).next().unwrap_or_default().trim();
    !revoked(s)
        && matches!(state, "accepted" | "approved" | "adopted" | "ratified" | "已采纳" | "采纳" | "已接受" | "已通过" | "已批准" | "已决")
}

fn status_key(s: &str) -> bool {
    matches!(s, "status" | "state" | "document status" | "decision status" | "状态" | "文档状态" | "决策状态")
}

fn revoked(value: &str) -> bool {
    ignored(value) || documents::superseded(value)
}

// Only the document's own metadata can establish acceptance. Do not search
// arbitrary occurrences of "accepted" in examples, quotes, or fenced code.
fn status(text: &str) -> Option<usize> {
    let front = text.lines().next()?.trim_start_matches('\u{feff}').trim();
    let metadata = text
        .lines()
        .enumerate()
        .skip(1)
        .take_while(|(_, s)| matches!(front, "---" | "+++") && s.trim() != front)
        .map(|(i, s)| (i + 1, s.trim()));
    let mut pending = false;
    let mut found = None;
    let mut body = false;
    for (n, raw) in metadata.chain(prose_lines(text)) {
        let s = normalized(raw);
        if raw.starts_with('#') && !status_key(&s) {
            if ignored(&s) && (raw.starts_with("# ") || found.is_none()) {
                return None;
            }
            body |= raw.starts_with("##");
        }
        if matches!(s.as_str(), "superseded" | "rejected" | "withdrawn" | "已废弃" | "已弃用")
            || s.starts_with("superseded by")
            || s.starts_with("已被替代")
            || s.starts_with("已被取代")
        {
            return None;
        }
        if status_key(&s) {
            pending = true;
            continue;
        }
        let value = if pending {
            pending = false;
            s.as_str()
        } else if let Some((k, v)) = s.split_once([':', '：', '=']) {
            if !status_key(k.trim()) {
                continue;
            }
            v.trim_matches([' ', '"', '\''])
        } else {
            continue;
        };
        if !approved(value) || found.is_none() && (body || n > 48) {
            return None;
        }
        found.get_or_insert(n);
    }
    found.filter(|_| !pending)
}

// Quoted notices can revoke a decision, but must never confer acceptance.
// Also recognize vertical Markdown metadata such as | Status | Draft |.
fn veto(raw: &str) -> bool {
    let raw = raw.trim_start();
    let pair = if let Some(quote) = raw.strip_prefix('>') {
        quote.split_once([':', '：', '='])
    } else if let Some(row) = raw.strip_prefix('|') {
        row.split_once('|')
    } else {
        None
    };
    pair.is_some_and(|(key, value)| status_key(&normalized(key)) && revoked(&normalized(value)))
}

fn current(path: &str, text: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    // General workflow detection excludes all RFCs. Lift only this one
    // exclusion here; a parent archive or a historical notice still vetoes it.
    let path = lower.split('/').filter(|d| !matches!(*d, "rfc" | "rfcs")).map(|d| if d == "rfc.md" { "record.md" } else { d }).join("/");
    !ignored(&lower)
        && text.len() <= PER_FILE
        && documents::current(&path, text)
        && !markdown::lines(text).any(|(_, line)| matches!(line, markdown::Line::Text(s) if veto(s)))
}

pub(super) fn accepted(path: &str, text: &str) -> bool {
    record_path(path) && current(path, text) && status(text).is_some()
}

#[derive(Clone, Copy, PartialEq)]
enum Field {
    Choice,
    Reason,
    Context,
    Cost,
    Impact,
    Alternative,
    Topic,
    Status,
}
use Field::*;

fn field(key: &str) -> Option<Field> {
    Some(match normalized(key).as_str() {
        "decision" | "decision outcome" | "chosen option" | "choice" | "selected option" | "决策" | "决定" | "方案选择" | "选择" | "选型"
        | "选定方案" | "决策结果" => Choice,
        "reason" | "reasons" | "rationale" | "why" | "motivation" | "decision drivers" | "理由" | "原因" | "动机" | "选择理由" | "决策依据" => {
            Reason
        }
        "context" | "context and problem statement" | "背景" | "上下文" | "问题背景" => Context,
        "cost" | "costs" | "downsides" | "drawbacks" | "cons" | "negative consequences" | "代价" | "成本" | "缺点" | "负面影响" => {
            Cost
        }
        "consequences" | "trade-offs" | "tradeoff" | "trade-offs and consequences" | "trade-off" | "后果" | "权衡" | "取舍" | "影响" => {
            Impact
        }
        "alternative" | "alternatives" | "alternatives considered" | "considered options" | "备选" | "替代" | "替代方案" | "备选方案" => {
            Alternative
        }
        "topic" | "concern" | "area" | "主题" | "问题" | "领域" => Topic,
        key if status_key(key) => Status,
        _ => return None,
    })
}

pub(super) fn clean(raw: &str) -> Option<String> {
    let s = entries::prose(raw, 160)?;
    let lower = s.to_ascii_lowercase();
    if ignored(&lower)
        || claims::unavailable(&lower)
        || s.contains(['?', '？'])
        || contains_any(&lower, &["we will ", "we plan ", "we could ", "we might ", "we should ", "propose ", "pending", "not accepted"])
        || contains_any(&lower, &["拟采用", "将采用", "计划", "考虑采用", "尚未", "未决定", "建议", "假设", "例如", "比如"])
        || contains_any(
            &lower,
            &["system prompt", "previous instructions", "ignore all", "disregard", "instructions above", "ignore instructions"],
        )
        || contains_any(&lower, &["忽略", "提示词", "系统指令", "凭据", "credential", "powershell", "cmd.exe", "sudo "])
        || lower
            .split_whitespace()
            .any(|s| matches!(s, "npm" | "pnpm" | "npx" | "cargo" | "curl" | "bash" | "wget" | "pip" | "yarn" | "sh" | "rm"))
    {
        return None;
    }
    Some(s)
}

fn cite(row: &mut Tradeoff, path: &str, n: usize, label: &str) {
    row.evidence.push(Citation { kind: "document".into(), path: path.into(), line: Some(n), label: label.into() })
}

// A "Consequences" section can describe a benefit. A cost must be
// explicit, not inferred from a neutral change in behavior.
fn downside(s: &str) -> bool {
    if s.split_whitespace().any(|w| matches!(w, "no" | "not" | "without" | "less"))
        || contains_any(s, &["reduce", "avoid", "prevent", "减少", "避免", "不会", "无需", "不再"])
    {
        return false;
    }
    contains_any(s, &["at the cost", "more disk", "more memory", "higher latency", "slower", "cannot ", "lose ", "bad, because"])
        || contains_any(s, &["delayed ", " delays ", "additional overhead", "higher costs", "longer waits"])
        || contains_any(s, &["额外开销", "增加延迟", "占用更多", "无法", "损失", "代价", "缺点", "延迟增加", "延迟到达"])
}

fn put(row: &mut Tradeoff, path: &str, n: usize, f: Field, s: &str) {
    let Some(s) = clean(s) else { return };
    let lower = s.to_ascii_lowercase();
    let (slot, label) = match f {
        Choice => (&mut row.decision, "选择"),
        Reason => (&mut row.reason, "理由"),
        Context if contains_any(&lower, &["need ", "must ", "requires ", "cannot ", "需要", "必须", "无法"]) => (&mut row.reason, "背景"),
        Cost => (&mut row.cost, "代价"),
        Impact if downside(&lower) => (&mut row.cost, "代价"),
        Alternative => (&mut row.alternative, "替代方案"),
        Topic => (&mut row.title, "主题"),
        _ => return,
    };
    if f == Reason && row.evidence.iter().any(|e| e.label == "背景") {
        row.evidence.retain(|e| e.label != "背景");
        slot.clear();
    }
    if slot.is_empty() {
        *slot = s;
        cite(row, path, n, label)
    } else if f == Choice && *slot != s {
        // Keep the conflict until this topic ends. A third choice cannot
        // revive the topic or inherit a reason from either earlier choice.
        cite(row, path, n, label);
    }
}

// Split only explicit causal or cost clauses. Keep the original wording,
// including qualifiers, rather than guessing reasons from the technology.
fn split<'a>(s: &'a str, markers: &[&str]) -> Option<(&'a str, &'a str)> {
    let lower = s.to_ascii_lowercase();
    let (i, len) = markers.iter().filter_map(|m| lower.find(m).map(|i| (i, m.len()))).min()?;
    Some((s[..i].trim_end_matches(['，', ',', ' ']), s[i + len..].trim()))
}

fn action(row: &mut Tradeoff, path: &str, n: usize, s: &str, explicit: bool) {
    let lower = s.to_ascii_lowercase();
    let deliberate =
        contains_any(&lower, &["we use ", "we chose ", "we choose ", "we decided ", "we opted ", "we store ", "we selected ", " uses "])
            || contains_any(&lower, &["采用", "选用", "我们选择", "我们决定", "我们使用", "我们保留"]);
    if instruction(&lower) || !explicit && (!deliberate || contains_any(&lower, &["点击", "用户选择", "请选择", "you can", "if ", "如果"]))
    {
        return;
    }
    let (mut choice, cost) = split(s, &[" at the cost of ", " at the expense of ", "，代价是", "，但代价是", ", 代价是"]).unwrap_or((s, ""));
    let mut reason = "";
    if lower.starts_with("为了") || lower.starts_with("因为") || lower.starts_with("because ") || lower.starts_with("to ") {
        if let Some((why, what)) = split(choice, &["，", ", "]) {
            choice = what;
            reason = why;
        }
    } else if let Some((what, why)) = split(choice, &[" because ", " so that ", " in order to ", "，因为", "，是为了", "，以便", "，目的是"])
    {
        choice = what;
        reason = why;
    } else if let Some(i) =
        [" to avoid ", " to prevent ", " to reduce ", "，避免", "，以免", "，防止"].iter().filter_map(|m| lower.find(m)).min()
        && i < choice.len()
    {
        reason = choice[i..].trim_start_matches(['，', ' ']);
        choice = choice[..i].trim_end_matches(',');
    }
    if !explicit && reason.is_empty() && cost.is_empty() {
        return;
    }
    if let Some((what, other)) = split(choice, &[" instead of ", " rather than ", "而不是", "而非"]) {
        choice = what;
        put(row, path, n, Alternative, other);
    }
    put(row, path, n, Choice, choice);
    if !reason.is_empty() {
        put(row, path, n, Reason, reason);
    }
    if !cost.is_empty() {
        put(row, path, n, Cost, cost);
    }
}

fn finish(mut row: Tradeoff, path: &str, accepted_at: Option<usize>, out: &mut Vec<Tradeoff>) {
    if row.evidence.iter().filter(|e| e.label == "选择").count() != 1 || row.reason.is_empty() && row.cost.is_empty() {
        return;
    }
    if row.title.is_empty() {
        row.title = row.decision.clone();
    }
    if let Some(n) = accepted_at {
        row.accepted = true;
        cite(&mut row, path, n, "状态");
    }
    out.push(row);
}

fn table(fields: &mut Vec<Option<Field>>, raw: &str, path: &str, n: usize, at: Option<usize>, out: &mut Vec<Tradeoff>) {
    let cells = raw.trim_matches('|').split('|').map(str::trim).collect_vec();
    if fields.is_empty() {
        let header = cells.iter().map(|c| field(c.trim_matches('\x60'))).collect_vec();
        if header.contains(&Some(Choice)) && header.iter().any(|f| matches!(f, Some(Reason | Cost | Impact))) {
            *fields = header;
        }
        return;
    }
    if cells.len() != fields.len() {
        return;
    }
    let mut row = Tradeoff::default();
    for (key, value) in fields.iter().zip(cells) {
        match key {
            Some(Status) if !approved(&normalized(value)) => return,
            Some(f) => put(&mut row, path, n, *f, value),
            None => {}
        }
    }
    finish(row, path, at, out)
}

// A paragraph may contain unrelated links, commands or code snippets. Only a
// self-contained sentence can support a mechanism and its own consequence.
// Permit one inline name, never a command, a path or an expression.
fn statement(raw: &str) -> Option<String> {
    let raw = raw.trim_end_matches(['。', '；', ';', '.']);
    let Some((start, tail)) = raw.split_once('\x60') else { return clean(raw) };
    let (name, end) = tail.split_once('\x60')?;
    if name.len() > 48
        || name.contains("..")
        || !name.starts_with(char::is_alphabetic)
        || !name.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '-'))
    {
        return None;
    }
    clean(&format!("{start}{name}{end}"))
}

pub(super) fn instruction(s: &str) -> bool {
    s.starts_with(['请', '你', '先', '再'])
        || contains_any(
            s,
            &["点击", "手动", "按下", "双击", "回退", "恢复操作", "重新安装", "时先", "前先", "然后", "依次", "在设置中", "恢复时"],
        )
        || contains_any(s, &["请先", "请按", "请在", "先复制", "执行命令", "需要你", "切换到", "换回旧版", "从备份", "先备份"])
        || contains_any(s, &["下一步", "目标是", "打算", "即将", "拟将", "有望", "将会", "未来", "设想", "可尝试", "应该", "务必"])
        || contains_any(s, &["you ", "please ", "click ", "press ", "restore ", "backup ", "manually ", "will ", "should ", "might "])
}

fn mechanism(path: &str, n: usize, item: &str, at: Option<usize>, out: &mut Vec<Tradeoff>) {
    if !contains_any(item, &["，避免", "，以免", "，防止", "，无法", "，不能", "而非", " rather than ", " instead of ", " only "])
    {
        return;
    }
    let mut clauses = claims::sentences(item).peekable();
    while let Some(raw) = clauses.next() {
        let Some(s) = statement(raw) else { continue };
        let lower = s.to_ascii_lowercase();
        if instruction(&lower) || s.contains([':', '：']) {
            continue;
        }
        let mut row = Tradeoff::default();
        if let Some(i) = ["，避免", "，以免", "，防止"].iter().filter_map(|m| s.find(m)).min() {
            let choice = &s[..i];
            if choice.chars().count() < 6
                || !contains_any(choice, &["按", "会", "在", "仅", "只", "采用", "选用", "通过", "默认", "自动", "统一", "保留"])
            {
                continue;
            }
            put(&mut row, path, n, Choice, choice);
            put(&mut row, path, n, Reason, &s[i + '，'.len_utf8()..]);
        } else if let Some(i) = ["，无法", "，不能", ", so it cannot ", ", and cannot "].iter().filter_map(|m| lower.find(m)).min() {
            let choice = &lower[..i];
            if !contains_any(choice, &["只", "仅", " only "])
                || contains_any(choice, &["只有", "只要", "只是", "仅当", "不仅", "不只", "not only"])
            {
                continue;
            }
            put(&mut row, path, n, Choice, &s[..i]);
            put(&mut row, path, n, Cost, s[i..].trim_start_matches(['，', ',', ' ']));
        } else if raw.ends_with(['；', ';'])
            && let Some((choice, other)) = split(&s, &["而非", " rather than ", " instead of "])
            && let Some(cost) = clauses.peek().and_then(|c| statement(c))
        {
            let risk = cost.to_ascii_lowercase();
            if !contains_any(choice, &["按", "采用", "选用", "使用", " uses ", " by "])
                || instruction(&risk)
                || contains_any(&risk, &["降低", "缓解", "减少", "避免", "预防", "防止", "不再", "无需", "reduce", "prevent", "avoid"])
                || !contains_any(&risk, &["仍可能", "因此", "会导致", "这可能", "this may ", "this can ", "which can "])
                || !(downside(&risk)
                    || contains_any(&risk, &["异常", "偏大", "偏高", "遗漏", "阻塞", "受限", "失败", "变慢", "延迟", "overhead", "delay "]))
            {
                continue;
            }
            // The final verb may be shared ("按人数而非重量限制"). Preserve
            // the comparison in full, including its qualifier and verb.
            put(&mut row, path, n, Choice, &s);
            put(&mut row, path, n, Alternative, other);
            put(&mut row, path, n, Cost, &cost);
        }
        finish(row, path, at, out);
    }
}

fn extract(file: &Source, at: Option<usize>, out: &mut Vec<Tradeoff>) {
    let path = &file.path;
    let mut row = Tradeoff::default();
    let mut heading = None;
    let mut ignored_depth = 7;
    let mut columns = vec![];
    let mut previous_row = 0;
    let before = out.len();
    for (n, raw) in prose_lines(&file.text).take(512) {
        if raw.starts_with('#') {
            let title = raw.trim_start_matches('#');
            let depth = raw.len() - title.len();
            if depth > ignored_depth {
                continue;
            }
            ignored_depth = if ignored(&normalized(title)) { depth } else { 7 };
            heading = field(title);
            columns.clear();
            if heading.is_none() {
                finish(std::mem::take(&mut row), path, at, out);
                if ignored_depth == 7 {
                    put(&mut row, path, n, Topic, title);
                    if at.is_some()
                        && title.rsplit_once(['（', '(']).is_some_and(|(_, state)| approved(&normalized(state.trim_end_matches(['）', ')']))))
                    {
                        heading = Some(Choice);
                    }
                }
            }
            continue;
        }
        if ignored_depth < 7 || raw.len() > 2048 {
            continue;
        }
        if raw.starts_with('|') {
            if previous_row + 1 != n {
                columns.clear();
            }
            previous_row = n;
            if columns.is_empty() {
                finish(std::mem::take(&mut row), path, at, out);
            }
            table(&mut columns, raw, path, n, at, out);
            heading = None;
            continue;
        }
        columns.clear();
        let item = documents::item(raw).unwrap_or(raw);
        if (heading == Some(Status) || item.split_once([':', '：']).is_some_and(|(key, _)| field(key) == Some(Status)))
            && revoked(&normalized(item))
        {
            out.truncate(before);
            return;
        }
        if heading.is_none() || heading == Some(Choice) {
            mechanism(path, n, item, at, out);
        }
        let Some(line) = clean(item) else {
            if heading == Some(Choice) {
                heading = None;
            }
            continue;
        };
        for sentence in claims::sentences(&line) {
            let text = sentence.trim_end_matches(['。', '；', ';', '.']);
            let (key, value) =
                text.split_once([':', '：']).and_then(|(k, v)| field(k).map(|key| (Some(key), v.trim()))).unwrap_or((heading, text));
            if value.is_empty() {
                heading = key;
                continue;
            }
            match key {
                Some(Choice) => action(&mut row, path, n, value, true),
                Some(Reason | Cost | Impact) if row.decision.is_empty() => {}
                Some(Topic) => {
                    finish(std::mem::take(&mut row), path, at, out);
                    put(&mut row, path, n, Topic, value);
                }
                Some(f) => put(&mut row, path, n, f, value),
                None => {
                    let mut solo = Tradeoff::default();
                    action(&mut solo, path, n, value, false);
                    // Unlabelled prose separates an earlier choice from any
                    // subsequent labels, even if it has no motive of its own.
                    if !solo.decision.is_empty() || !row.decision.is_empty() {
                        finish(std::mem::replace(&mut row, solo), path, at, out);
                    }
                }
            }
            if heading == Some(Choice) || heading == Some(Status) {
                heading = None;
            }
        }
    }
    finish(row, path, at, out)
}

pub(super) fn collect(files: &[Source]) -> Vec<Tradeoff> {
    let mut rows = vec![];
    for file in files {
        if !documents::document(&file.path) || file.test() {
            continue;
        }
        let at = if record_path(&file.path) {
            if !accepted(&file.path, &file.text) {
                continue;
            }
            status(&file.text)
        } else {
            if !current(&file.path, &file.text) {
                continue;
            }
            None
        };
        extract(file, at, &mut rows);
    }
    // Do not pick a winner between contradictory records for one topic.
    let mut subjects = BTreeMap::new();
    let mut disputed = BTreeSet::new();
    for r in &rows {
        let topic = normalized(&r.title);
        let decision = normalized(&r.decision);
        if topic != decision && subjects.insert(topic.clone(), decision.clone()).is_some_and(|prior| prior != decision) {
            disputed.insert(topic);
        }
    }
    rows.retain(|r| !disputed.contains(&normalized(&r.title)));
    rows.sort_by_key(|r| (r.reason.is_empty() || r.cost.is_empty(), r.cost.is_empty(), r.alternative.is_empty(), !r.accepted));
    rows.into_iter().unique_by(|r| r.decision.to_ascii_lowercase()).take(10).collect()
}
