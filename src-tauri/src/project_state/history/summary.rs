//! Summarize the same redacted, first-parent records as the expandable list.
//! A shared file is not a link to every operation implemented in that file.
use super::*;

// Avoid letting a large older change or a long trail of maintenance commits
// drown out what somebody resuming work is most likely to need.
const RECENT: usize = 6;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Intent {
    Feature,
    Fix,
    Revert,
    Performance,
    Refactor,
    Documentation,
    Tests,
    Maintenance,
    Unknown,
}

impl Intent {
    fn from_prefix(prefix: &str) -> Self {
        match prefix.to_ascii_lowercase().as_str() {
            "feat" | "feature" | "新增" | "功能" => Self::Feature,
            "fix" | "bugfix" | "hotfix" | "修复" | "修正" => Self::Fix,
            "revert" | "回退" | "撤销" | "回滚" => Self::Revert,
            "perf" | "性能" => Self::Performance,
            "refactor" | "重构" => Self::Refactor,
            "docs" | "doc" | "文档" => Self::Documentation,
            "test" | "tests" | "测试" => Self::Tests,
            "build" | "ci" | "style" | "chore" | "deps" | "构建" | "维护" => Self::Maintenance,
            _ => Self::Unknown,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Feature => "新增功能",
            Self::Fix => "修复",
            Self::Revert => "回退",
            Self::Performance => "性能调整",
            Self::Refactor => "重构",
            Self::Documentation => "文档更新",
            Self::Tests => "测试改动",
            Self::Maintenance => "工程维护",
            Self::Unknown => "改动",
        }
    }

    fn supporting(self) -> bool {
        matches!(self, Self::Documentation | Self::Tests | Self::Maintenance)
    }
}

fn valid_scope(s: &str) -> bool {
    s.chars().any(char::is_alphanumeric) && s.chars().count() <= 32 && s.chars().all(|c| c.is_alphanumeric() || "-_./".contains(c))
}

// Only a recognized prefix can mark an explicit scope. Preserve ordinary
// colons (including the reason for a change) in the quoted subject.
fn header(subject: &str) -> (Intent, Option<&str>, &str) {
    if let Some((prefix, body)) = subject.split_once([':', '：']) {
        let prefix = prefix.trim_end_matches('!');
        let (kind, scope) = match prefix.split_once(['(', '（']) {
            Some((kind, tail)) => (kind, tail.strip_suffix([')', '）']).filter(|s| valid_scope(s))),
            None => (prefix, None),
        };
        let intent = Intent::from_prefix(kind);
        if intent != Intent::Unknown && !body.trim().is_empty() {
            return (intent, scope, body.trim());
        }
    }
    let first = subject.split_whitespace().next().unwrap_or_default();
    let intent = match Intent::from_prefix(first) {
        i @ (Intent::Fix | Intent::Revert | Intent::Refactor) => i,
        _ if subject.starts_with("修复") => Intent::Fix,
        _ if subject.starts_with("回退") || subject.starts_with("回滚") => Intent::Revert,
        _ if subject.starts_with("重构") => Intent::Refactor,
        _ => Intent::Unknown,
    };
    (intent, None, subject)
}

// Quote a whole, already filtered subject. A generic "for", "to" or "why"
// may just introduce a destination or an object, not the reason for a change.
pub(crate) fn states_reason(description: &str) -> bool {
    let description = description.strip_prefix("提交 ").and_then(|s| s.split_once(" · ")).map_or(description, |(_, title)| title);
    let (intent, _, description) = header(description);
    let lower = description.to_ascii_lowercase();
    if intent == Intent::Revert || lower.contains(['?', '？']) || contains_any(&lower, &["revert \"", "revert '"]) {
        return false;
    }
    [
        " because ",
        " so that ",
        " in order to ",
        " to avoid ",
        " to prevent ",
        " to reduce ",
        " to ensure ",
        " due to ",
        "为了",
        "因为",
        "由于",
        "以免",
        "以防",
        "避免",
        "防止",
        "以便",
        "以减少",
        "以降低",
        "以确保",
    ]
    .iter()
    .any(|marker| {
        lower.split_once(marker).is_some_and(|(before, after)| {
            let premise = !before.trim().is_empty() || after.contains(['，', ',']);
            premise && after.trim().chars().filter(|c| c.is_alphanumeric()).take(2).count() == 2
        })
    })
}

fn supporting_path(path: &str) -> Option<Intent> {
    let p = path.to_ascii_lowercase();
    let name = p.rsplit('/').next()?;
    if p.split('/').any(|s| matches!(s, "test" | "tests" | "__tests__" | "spec" | "specs"))
        || name.starts_with("test_")
        || name.starts_with("tests.")
        || contains_any(name, &[".spec.", ".test.", "_test."])
    {
        return Some(Intent::Tests);
    }
    if p.split('/').any(|s| matches!(s, "doc" | "docs")) || name.ends_with(".md") || name.ends_with(".rst") {
        return Some(Intent::Documentation);
    }
    None
}

fn common_area(paths: &[&str]) -> String {
    let Some(first) = paths.first() else { return "范围未明".into() };
    let mut area = first.rsplit_once('/').map(|(dir, _)| dir).unwrap_or_default();
    while !area.is_empty() && paths.iter().any(|p| !p.strip_prefix(area).is_some_and(|s| s.starts_with('/'))) {
        area = area.rsplit_once('/').map(|(dir, _)| dir).unwrap_or_default();
    }
    if valid_scope(area) {
        area.into()
    } else if paths.len() == 1 && valid_scope(first) {
        first.to_string()
    } else if paths.iter().all(|p| !p.contains('/')) {
        "项目根目录".into()
    } else {
        "多个目录".into()
    }
}

struct Entry<'a> {
    position: usize,
    commit: &'a Commit,
    intent: Intent,
    description: &'a str,
}

// Keep the whole subject after any conventional prefix. A clipped imperative
// can lose "unless …", "except …" or "仅限 …" and reverse what a reader learns.
fn width(text: &str) -> usize {
    text.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum()
}

impl Entry<'_> {
    fn informative(&self) -> bool {
        let s = self.description;
        if self.intent == Intent::Revert {
            return true;
        }
        if s.starts_with("Merge ") || s.starts_with("fixup!") || s.starts_with("squash!") {
            return false;
        }
        s.split_whitespace().filter(|word| word.chars().any(char::is_alphabetic)).nth(1).is_some()
            || s.chars().filter(|c| ('\u{4e00}'..='\u{9fff}').contains(c)).nth(2).is_some()
    }

    fn quote(&self) -> String {
        // Only scopes supplied by the author belong in the prose. A path
        // inferred from changed files is available in the expandable detail.
        let scope = header(&self.commit.subject).1.map(|s| format!("「{s}」的")).unwrap_or_default();
        let kind = if self.intent == Intent::Unknown { "" } else { self.intent.label() };
        format!("{scope}{kind}提交写道“{}”", self.description)
    }
}

fn classify(commit: &Commit) -> (String, Intent, &str) {
    let (mut intent, scope, description) = header(&commit.subject);
    let mut main = Vec::new();
    let mut other = None;
    for path in &commit.paths {
        match supporting_path(path) {
            Some(Intent::Tests) => other = Some(Intent::Tests),
            Some(_) => {
                other.get_or_insert(Intent::Documentation);
            }
            None => main.push(path.as_str()),
        }
    }
    if main.is_empty()
        && let Some(support) = other
    {
        // A "fix" touching just test cases is not evidence of a product fix.
        // Hidden paths are unknown. Use only the visible scope.
        intent = support;
    }
    let area = if let Some(scope) = scope {
        scope.to_owned()
    } else if main.is_empty() {
        common_area(&commit.paths.iter().map(String::as_str).collect_vec())
    } else {
        common_area(&main)
    };
    (area, intent, description)
}

struct Group<'a> {
    area: String,
    supporting: bool,
    entries: Vec<Entry<'a>>,
}

impl Group<'_> {
    fn recent(&self) -> &[Entry<'_>] {
        &self.entries[..self.entries.partition_point(|e| e.position < RECENT)]
    }

    fn visible(&self) -> bool {
        self.recent().iter().any(|e| !e.description.is_empty() || !e.commit.paths.is_empty())
    }

    fn lead(&self) -> Option<&Entry<'_>> {
        self.recent().iter().find(|e| e.informative())
    }

    fn priority(&self) -> (bool, bool, bool, usize) {
        let lead = self.lead();
        (!self.visible(), self.supporting, lead.is_none(), lead.unwrap_or(&self.entries[0]).position)
    }

    fn title(&self) -> String {
        format!("{} · {} 次提交", self.area, self.entries.len())
    }

    fn detail(&self) -> String {
        let kinds = labels(&self.entries);
        let paths = self.entries.iter().flat_map(|e| &e.commit.paths).unique().count();
        if paths == 0 {
            return format!("{kinds} · 无可列出的路径");
        }
        let qualifier = if self.entries.iter().any(|e| e.commit.omitted != 0) { "至少 " } else { "" };
        format!("{kinds} · {qualifier}{paths} 个路径")
    }

    fn highlight(&self) -> Value {
        let recent = self.recent();
        if let Some(entry) = self.lead().or_else(|| recent.iter().find(|e| !e.description.is_empty())) {
            json!({"text":entry.quote(),"commits":[entry.commit.id]})
        } else {
            let text = format!("「{}」的提交标题不可用，可展开核对文件范围。", self.area);
            json!({"text":text,"commits":recent.iter().map(|e| e.commit.id.as_str()).collect_vec()})
        }
    }
}

fn brief(focus: &[&Group<'_>]) -> String {
    let mut text = String::new();
    for entry in focus.iter().filter_map(|g| g.lead()) {
        let line = entry.quote();
        if width(&text) + width(&line) > 140 {
            continue;
        }
        text.push_str(&line);
        text.push('。');
        if entry.intent == Intent::Revert {
            break;
        }
    }
    if text.is_empty() && !focus.is_empty() {
        if focus.iter().all(|g| g.recent().iter().all(|e| e.description.is_empty())) {
            return "近期提交标题不可用，可展开核对改动路径。".into();
        }
        return format!("近期提交涉及{}，可展开核对完整标题。", labels(focus[0].recent()));
    }
    text
}

fn labels(entries: &[Entry<'_>]) -> String {
    let labels = entries.iter().map(|e| e.intent).filter(|i| *i != Intent::Unknown).unique().map(Intent::label).join("、");
    if labels.is_empty() { "改动".into() } else { labels }
}

pub(crate) fn present(history: History) -> Value {
    let mut groups: Vec<Group> = Vec::new();
    let mut first_revert = RECENT;
    for (position, commit) in history.commits.iter().enumerate() {
        let (area, intent, description) = classify(commit);
        if intent == Intent::Revert {
            first_revert = first_revert.min(position);
        }
        let supporting = intent.supporting();
        let entry = Entry { position, commit, intent, description };
        if let Some(group) = groups.iter_mut().find(|g| g.area == area && g.supporting == supporting) {
            group.entries.push(entry);
        } else {
            groups.push(Group { area, supporting, entries: vec![entry] });
        }
    }
    groups.sort_by_key(Group::priority);
    let count = history.commits.len();
    // Do not headline a feature that a newer revert could have undone. All
    // commits remain inspectable in the detail regardless of headline rank.
    let mut focus =
        groups.iter().take_while(|g| g.visible()).filter(|g| g.lead().unwrap_or(&g.entries[0]).position <= first_revert).take(2).collect_vec();
    if focus.iter().any(|g| !g.supporting) {
        focus.retain(|g| !g.supporting);
    }
    let brief = brief(&focus);
    let highlights = focus.iter().map(|g| g.highlight()).collect_vec();
    let rows = groups
        .iter()
        .map(|g| {
            let commits = g.entries.iter().map(|e| e.commit).collect_vec();
            json!({"title":g.title(),"detail":g.detail(),"commits":commits})
        })
        .collect_vec();
    let mut note = format!("沿当前分支的第一父链读取 {count} 次提交，依据标题和路径归类。");
    if history.shallow {
        note.push_str("浅克隆，早期记录不完整。")
    }
    if history.truncated {
        note.push_str("仅列最近一段历史。")
    }
    if history.commits.iter().any(|c| c.omitted > 0) {
        note.push_str("部分路径未列出。");
    }
    if history.commits.iter().any(|c| c.subject.is_empty()) {
        note.push_str("部分标题不可用。");
    }
    // The topical order above is for people. Preserve the first-parent order
    // separately for consumers selecting the N newest redacted subjects.
    let order = history.commits.iter().map(|c| &c.id).collect_vec();
    let mut view = json!({"count":count,"order":order,"note":note,"groups":rows,"brief":brief,"highlights":highlights});
    // A previous rationale in the same folder may pertain to a different
    // change. Only the leading title of a highlighted topic is eligible.
    let rationale = focus
        .iter()
        .filter(|g| !g.supporting)
        .map(|g| &g.entries[0])
        .filter(|e| e.position < first_revert && states_reason(&e.commit.subject))
        .min_by_key(|e| e.position);
    if let Some(reason) = rationale {
        view["rationale"] = json!({"text":reason.commit.subject,"commit":reason.commit.id});
    }
    view
}
