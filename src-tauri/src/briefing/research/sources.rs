//! Compare the two recorded sides of a change locally. A repeated keyword
//! suggests where to look; it is never proof of a design decision or a test.
use super::*;
use crate::project_state::{baseline, capability::Inventory, history};

// Only known concepts, counts, and fixed descriptions can leave this module.
// No free-form subject, comment, local path, symbol or commit message.
const TERMS: &[(&str, &[&str])] = &[
    ("Redis", &["redis", "ioredis"]),
    ("SQLite", &["sqlite", "rusqlite"]),
    ("PostgreSQL", &["postgres", "postgresql"]),
    ("数据库", &["database", "数据库", "sqlx", "select ", "数据库查询"]),
    ("缓存", &["cache", "缓存"]),
    ("离线使用", &["offline", "离线"]),
    ("网络请求", &["fetch(", "reqwest", "httpclient", "axios", "网络请求"]),
    ("本地存储", &["localstorage", "indexeddb", "local copies", "本地存储", "本地索引"]),
    ("磁盘占用", &["disk space", "磁盘"]),
    ("内存占用", &["memory usage", "内存占用"]),
    ("请求延迟", &["latency", "延迟"]),
    ("性能", &["性能", "performance", "吞吐"]),
    ("回退", &["fallback", "回退", "降级"]),
    ("超时", &["timeout", "超时"]),
    ("重试", &["retry", "重试"]),
    ("登录", &["login", "登录"]),
    ("权限", &["permission", "权限", "authorization"]),
    ("认证", &["认证", "authenticate"]),
    ("发布", &["publish", "发布"]),
    ("构建", &["build", "构建", "打包"]),
    ("测试", &["test(", "#[test]", "测试"]),
    ("类型检查", &["typecheck", "类型检查", "tsc "]),
    ("私聊", &["私聊", "send_private_msg"]),
    ("配对", &["pairing", "配对", "绑定"]),
    ("通知", &["notify", "notification", "通知"]),
    ("同步", &["同步", "synchronize"]),
    ("队列", &["queue", "队列"]),
    ("并发", &["mutex", "并发", "concurrency"]),
    ("流式读取", &["streaming", "流式"]),
    ("快照", &["snapshot", "快照"]),
    ("兼容性", &["compatibility", "兼容"]),
    ("一致性", &["consistency", "一致性"]),
    ("维护成本", &["维护成本", "maintenance"]),
    ("复杂度", &["复杂度", "complexity"]),
    ("可用性", &["availability", "可用性"]),
    ("隐私", &["privacy", "隐私"]),
];

type Terms = BTreeSet<&'static str>;

fn terms(text: &str) -> Terms {
    let lower = text.to_ascii_lowercase();
    TERMS.iter().filter_map(|(name, words)| contains_any(&lower, words).then_some(*name)).collect()
}

fn topics(text: &str) -> String {
    terms(text).into_iter().take(4).join("、")
}

fn related(paths: &BTreeSet<&str>, refs: &[crate::project_state::capability::Citation]) -> bool {
    refs.iter().any(|r| paths.contains(r.path.as_str()))
}

fn design(inv: &Inventory, paths: &BTreeSet<&str>, query: &Terms, phrase: &str, mut extra: Option<&mut Facts>) -> String {
    let candidates = inv.context.choices.iter().filter(|c| {
        !c.evidence.is_empty()
            && c.evidence.iter().all(|e| e.kind == "document" && inv.files.contains_key(&e.path) && !inv.hidden_dispute_files.contains(&e.path))
    });
    let best = candidates
        .filter_map(|c| {
            let mut subject = terms(&c.title);
            subject.extend(terms(&c.decision));
            let named = c.title.chars().count() >= 2 && phrase.contains(&c.title);
            let score = subject.intersection(query).count() + usize::from(related(paths, &c.evidence)) + 3 * usize::from(named);
            (score > 0).then_some(((score, c.accepted), c))
        })
        .max_by_key(|(rank, _)| *rank);
    let Some((_, c)) = best else {
        return "当前文档样本中未匹配到相关设计取舍，无法确认作者的动机。".into();
    };
    let status = if c.accepted { "已采纳记录" } else { "项目说明，未确认采纳" };
    let mut parts = vec![];
    for (label, body) in [("选择", &c.decision), ("背景", &c.reason), ("代价", &c.cost), ("备选", &c.alternative)] {
        if let Some(rows) = extra.as_deref_mut()
            && !body.is_empty()
            && safe(body)
        {
            rows.push(("设计片段", format!("{status}，{label}　{}", truncate_chars(body, 100))));
        }
        let labels = topics(body);
        if !labels.is_empty() {
            parts.push(format!("{label}涉及{labels}"));
        } else if !body.is_empty() {
            parts.push(format!("{label}见本机原文"));
        }
    }
    format!("找到可能相关的{status}。{}。仍需核对是否适用本次变更。", parts.join("，"))
}

fn history_summary(log: &history::History, paths: &BTreeSet<&str>, extra: Option<&mut Facts>) -> String {
    let hits = log.commits.iter().filter(|c| c.paths.iter().any(|p| paths.contains(p.as_str()))).collect_vec();
    let mut line = format!("近期 {} 次提交中，{} 次涉及同一批文件。", log.commits.len(), hits.len());
    if let Some(rows) = extra {
        for c in hits.iter().filter(|c| !c.subject.is_empty() && safe(&c.subject)).take(2) {
            rows.push(("提交标题片段", truncate_chars(&c.subject, 100)));
        }
    }
    let reason = hits.iter().find(|c| history::states_reason(&c.subject));
    if let Some(c) = reason {
        let labels = topics(&c.subject);
        if labels.is_empty() {
            line.push_str("有提交说明了理由，内容留在本机。");
        } else {
            line.push_str(&format!("有提交说明了理由，标题涉及{labels}。"));
        }
        line.push_str("同文件不代表同一改动。");
    }
    if log.truncated || log.shallow || log.commits.iter().any(|c| c.omitted > 0) {
        line.push_str("历史采样不完整。");
    }
    line
}

fn comparison(pairs: &[review::Pair], committed: bool, query: &mut Terms) -> String {
    let mut old = Terms::new();
    let mut new = Terms::new();
    for pair in pairs {
        old.extend(terms(&pair.old));
        new.extend(terms(&pair.new));
    }
    let added = new.difference(&old).copied().collect_vec();
    let removed = old.difference(&new).copied().collect_vec();
    let before = if committed { "提交区间起点" } else { "工作区基准" };
    let after = if committed { "区间终点" } else { "回合结束的工作区" };
    let mut result = format!("对照{before}和{after}，核对了 {} 份文件。", pairs.len());
    if !added.is_empty() {
        result.push_str(&format!("新版本才出现的线索有{}。", added.iter().take(5).join("、")));
    }
    if !removed.is_empty() {
        result.push_str(&format!("仅旧版本出现{}。", removed.iter().take(5).join("、")));
    }
    let common = old.intersection(&new).filter(|s| query.contains(**s) || (added.is_empty() && removed.is_empty())).take(3).join("、");
    if !common.is_empty() {
        result.push_str(&format!("两版都提到{common}。"));
    }
    if old.is_empty() && new.is_empty() {
        result.push_str("没有可可靠概括的实现线索。");
    } else {
        result.push_str("仅为文本对比，无法证明实际运行路径。");
    }
    query.extend(added);
    query.extend(removed);
    result
}

// Keep a small matched pair of code samples. Drop quoted strings and comment
// lines; do not forward raw manifests, tests, command lines or path strings.
fn sample(text: &str, other: &str, query: &Terms) -> String {
    let existing = other.lines().map(str::trim).collect::<HashSet<_>>();
    text.lines()
        .map(str::trim)
        .filter(|l| {
            (5..=180).contains(&l.len())
                && !existing.contains(l)
                && !l.starts_with(['#', '*', '-'])
                && !l.contains(['"', '\'', '\x60', '[', ']'])
                && safe(l)
        })
        .take(96)
        .sorted_by_key(|l| terms(l).is_disjoint(query))
        .take(4)
        .join("\n")
}

fn code(pairs: &[review::Pair], query: &Terms, output: &mut Facts) {
    let mut samples = pairs
        .iter()
        .filter(|p| {
            let name = p.path.to_ascii_lowercase();
            !contains_any(&name, &["test", "spec.", "mock", "fixture", "example", "vendor/", "config", "secret", "credential"])
                && name
                    .rsplit_once('.')
                    .is_some_and(|(_, ext)| matches!(ext, "ts" | "rs" | "js" | "py" | "go" | "java" | "tsx" | "vue" | "kt" | "swift" | "cs"))
        })
        .filter_map(|p| {
            let old = sample(&p.old, &p.new, query);
            let new = sample(&p.new, &p.old, query);
            if old.is_empty() && new.is_empty() {
                return None;
            }
            let matches = terms(&old).union(&terms(&new)).filter(|label| query.contains(**label)).count();
            Some((matches, old, new))
        })
        .collect_vec();
    samples.sort_by_key(|s| Reverse(s.0));
    for (_, old, new) in samples.into_iter().take(1) {
        if !old.is_empty() {
            output.push(("旧版代码片段", truncate_chars(&old, 220)));
        }
        if !new.is_empty() {
            output.push(("新版代码片段", truncate_chars(&new, 220)));
        }
    }
}

pub(super) async fn read(path: &str, unit: &WorkUnit, topic: &str, question: &str, excerpts: bool) -> Option<(Facts, Facts)> {
    if unit.project_id != format!("proj_{}", project_key(path)) || crate::codex::validate_project(path).is_err() {
        return None;
    }
    // The independent scanner checks repository root and content stability.
    // Its inventory supplies approved project documentation, never personal notes.
    let (inv, pending) = tokio::join!(baseline::scan(path), history::Pending::read(path));
    let inv = inv.ok()?;
    let mut query = terms(topic);
    query.extend(terms(question));
    let mut facts = vec![];
    let mut extra = vec![];
    let mut paths = BTreeSet::new();
    let review = unit.change_set.complete_review();
    let batches = [review.and_then(|r| r.evidence.as_ref()), review::committed_batch(unit)];
    for batch in batches.into_iter().flatten() {
        let pairs = review::revisit(path, batch).await;
        if pairs.is_empty() {
            continue;
        }
        let matched = |p: &str| pairs.iter().any(|f| f.path == p);
        paths.extend(batch.files.iter().map(|f| f.path.as_str()).filter(|p| matched(p)));
        let checked = batch.checked().filter(|o| o.item.sources.iter().all(|s| matched(&s.path)));
        let found = checked.filter_map(|o| o.item.focus()).find(|f| f.question == topic);
        if let Some(focus) = found {
            facts.push(("变更核对", focus.fact));
        }
        facts.push(("源码对照", comparison(&pairs, batch.range.is_some(), &mut query)));
        if excerpts {
            code(&pairs, &query, &mut extra);
        }
    }
    if paths.is_empty() {
        facts.push(("源码对照", "没有能同时匹配当时两版内容的源码，可能已再次修改。".into()));
        if unit.change_set.scope == ChangeScope::WorktreeAtTurnEnd {
            paths.extend(unit.change_set.files.iter().filter(|f| review::visible(&f.path)).map(|f| f.path.as_str()).take(24));
        }
    }
    if let Some(head) = &inv.head {
        let log = pending.finish(head).await.ok()?;
        if !paths.is_empty() {
            facts.push(("提交历史", history_summary(&log, &paths, excerpts.then_some(&mut extra))));
        }
    }
    let routes = inv
        .context
        .routes
        .iter()
        .filter(|r| related(&paths, &r.evidence))
        .filter_map(|r| match r.channel.as_str() {
            "ipc" => Some("桌面命令"),
            "http" => Some("同源网络请求"),
            _ => None,
        })
        .counts();
    if !routes.is_empty() {
        let summary = routes.into_iter().sorted().map(|(kind, n)| format!("{n} 处{kind}")).join("、");
        facts.push(("当前调用关系", format!("在涉及的文件中找到了{summary}的发起端和处理端，静态声明不能证明运行成功。")));
    }
    facts.push(("设计取舍", design(&inv, &paths, &query, &format!("{topic} {question}"), excerpts.then_some(&mut extra))));
    Some((facts, extra))
}
