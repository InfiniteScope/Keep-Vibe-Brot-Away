//! Phone editions use checked facts, not the list of touched files. This view
//! is rebuilt from cognition on startup. Never serialize user text into it.
use super::*;
use crate::project_state::checks::{CheckSet, OpenFailure, alert_keys, same_round, session_id};
use model::{observations, units};
use review::Kind;
use workunit::CheckKey;

records! {value pub(super) struct Edition {
    pub id: String, pub unit: String, pub due: Time, pub category: &'static str,
    resolved: Vec<Edition>, pub reading: Reading, pub(super) session: String,
} }

queries! { in Reading;
    selected(title: String, summary: &str, action: &str, basis: &str) -> Self =
        Self { title, summary: summary.into(), impact: "", next_action: action.into(), evidence_summary: basis.into() };
}

fn edition_id(project: &str, unit: &str, key: &str) -> String {
    format!("brief-{}", short_id(format!("{project}|{unit}|{key}"), 24))
}
pub(super) fn entry(u: &WorkUnit, key: &str, when: i64, reading: Reading) -> Edition {
    let (id, unit, session) = (edition_id(&u.project_id, &u.id, key), u.id.clone(), session_id(u));
    let due = Time::from_timestamp(when, 0).unwrap();
    let category = match (key, u.mode) {
        ("report", WorkUnitMode::Learning) => "学习",
        ("report", _) => "进展汇总",
        _ => "待确认",
    };
    Edition { id, unit, session, due, category, resolved: vec![], reading }
}

pub(super) fn followup(id: &str, unit: String, due: Time, reading: Reading) -> Edition {
    Edition { id: format!("brief-{id}"), unit, due, category: "关注进展", resolved: vec![], reading, session: String::new() }
}

impl Edition {
    queries! {
        pub urgent(&self) -> bool = self.category == "待确认";
        pub learning(&self) -> bool = self.category == "学习";
    }

    // Keep the original GUID and read state. The update is released with the
    // digest, so a successful retry does not cause a second interruption.
    fn rechecked(&self, names: &[CheckKey], left: &[CheckKey]) -> Self {
        let n = names.len();
        let (category, reading) = if left.is_empty() {
            let title = format!("原提醒中的 {n} 项检查已复查通过");
            let summary = format!("当时的检查失败{}，后来按原命令重跑通过。", labels(names.iter().copied(), ""));
            ("已复查", Reading::selected(title, &summary, "如有后续失败，请以更新的提醒为准。", "只统计本条提醒涉及的命令。"))
        } else {
            let (title, action) = remaining(left.iter().copied());
            let summary = format!("原来有 {n} 项检查失败，已有 {} 项按原命令重跑通过。", n - left.len());
            ("待确认", Reading::selected(title, &summary, action, "只统计本条提醒涉及的命令。"))
        };
        Self { category, reading, ..self.clone() }
    }
}

fn alert(u: &WorkUnit, item: &BriefItem, snapshot: &CognitionSnapshot) -> Option<Edition> {
    return_if!(item.risk < RiskLevel::P1, None);
    let high = snapshot.insights.iter().filter(|i| i.work_unit_id == u.id && i.risk_level >= RiskLevel::P1);
    let mut linked = high.filter(|i| item.source_refs.contains(&i.id));
    let (title, why, action, basis) = if item.category == Topic::Risk {
        // A low-priority signal cannot borrow severity from an unrelated TODO.
        let risks = linked.filter(|i| i.kind == InsightType::Risk).flat_map(|i| &i.risk_signals);
        let (topic, impact, next) = risks.filter(|s| **s != RiskSignal::Todo).min()?.guide();
        (format!("请优先核对{topic}"), impact, next, "高优先级事件提示了风险，尚未确认缺陷。")
    } else {
        linked.find(|i| i.kind == InsightType::Decision)?;
        let (subject, impact, next) = item.category.guide();
        (format!("{subject}需要你确认"), impact, next, "请查看桌面上的变更依据，决定接受改动还是保留现状。")
    };
    Some(entry(u, &format!("priority:{}", item.brief_id), item.updated_at.timestamp(), Reading::selected(title, why, action, basis)))
}

fn labels(checks: impl Iterator<Item = CheckKey>, separator: &str) -> String {
    let names = checks.filter_map(CheckKey::describe).map(|(label, _)| label).sorted().dedup().join("、");
    return_if!(names.is_empty(), names);
    if separator.is_empty() { format!("（{names}）") } else { format!("{separator}{names}") }
}

fn remaining(checks: impl ExactSizeIterator<Item = CheckKey> + Clone) -> (String, &'static str) {
    let title = format!("还有 {} 项待复查{}", checks.len(), labels(checks.clone(), ""));
    let one = checks.exactly_one().ok().and_then(CheckKey::describe);
    (title, one.map_or("优先重跑尚未通过的检查，核对最新结果。", |(_, kind)| kind.advice()))
}

fn subject(names: impl ExactSizeIterator<Item = CheckKey>) -> String {
    let n = names.len();
    match names.exactly_one().ok().and_then(CheckKey::describe) {
        Some((tool, Check::Test)) => format!("{tool} 测试"),
        Some((tool, _)) => tool.into(),
        None => format!("{n} 项检查"),
    }
}

fn failure(category: Topic, checks: &[CheckKey], recurring: bool) -> Reading {
    let (names, prior) = (checks.iter().copied(), if recurring { "同一命令此前已通过复查。" } else { "" });
    let title = match (checks.len(), recurring) {
        (_, true) => format!("{}再次失败", subject(names)),
        (1, false) => format!("{}失败", subject(names)),
        (n, _) => format!("{n} 项检查失败{}", labels(names, " · ")),
    };
    let mut kinds = checks.iter().map(|name| name.describe().map(|(_, c)| c));
    let kind = kinds.all_equal_value().ok().flatten();
    let context = match (kind, category) {
        (Some(Check::CompileTests), _) => "这条命令只编译测试，用例还没运行。".into(),
        (_, Topic::Checks) => "执行记录没有标明哪一步出了错。".into(),
        (_, t) => format!("本轮改动涉及{}，还不能确定是否与报错有关。", t.guide().0),
    };
    let action = kind.map_or("查看执行记录里的第一处报错，修复后用同一条命令复查。", Check::advice);
    Reading::selected(title, &format!("{prior}{context}"), action, "命令返回失败。简报未读取报告正文。")
}

// Checks may be retried hours later. Carry only open failures across digests
// within the same project and session. A quiet interval is not a resolution.
type ByUnit<'a> = HashMap<&'a String, Vec<&'a BriefItem>>;
type Facts = BTreeMap<(bool, Kind, String), (String, &'static str)>;
records! { runtime
    // A command that passed can fail again before its former neighbours are
    // fixed. Each alert owns only the remaining commands of its own occurrence.
    struct Group { index: usize, original: Vec<CheckKey>, open: Vec<CheckKey> }
    struct Session<'a> {
    pending: CheckSet, cleared: BTreeSet<CheckKey>, groups: Vec<Group>, carried: BTreeSet<CheckKey>,
    missing: BTreeMap<(&'a str, review::Script), (usize, Option<&'a str>)>,
} }

// Pages receipts identify the exact published wording, including partially
// resolved alerts. Use one renderer for both receipt checks and feed output.
pub(super) fn retained_alert(key: &str, g: &OpenFailure) -> Option<(Edition, Vec<CheckKey>)> {
    let open = g.open.iter().map(|a| a.key).collect_vec();
    let mut alert = Edition {
        id: edition_id(&format!("proj_{key}"), &g.unit, &g.brief_id),
        unit: g.unit.clone(),
        due: Time::from_timestamp(g.at, 0)?,
        session: g.session.clone(),
        resolved: vec![],
        category: "待确认",
        reading: failure(g.topic.unwrap_or(Topic::Checks), &open, g.recurring),
    };
    if open.len() != g.original.len() {
        alert = alert.rechecked(&g.original, &open);
    }
    Some((alert, open))
}

impl<'a> Session<'a> {
    fn resume(&mut self, key: &str, g: &OpenFailure, output: &mut Vec<Edition>) {
        let Some((alert, open)) = retained_alert(key, g) else { return };
        self.pending.open.extend(g.open.iter().map(|a| (a.key, *a)));
        self.groups.push(Group { index: output.len(), original: g.original.clone(), open });
        output.push(alert);
    }
    // An open failure survives a quiet period. A pass followed by another failure
    // before the digest keeps the existing alert open, without a second interruption.
    fn new_failures(&mut self, unit: &WorkUnit, fixed: &mut BTreeSet<CheckKey>) -> Vec<CheckKey> {
        let update = self.pending.update(unit);
        alert_keys(&update.opened, update.fixed, fixed)
    }

    fn round(&mut self, round: &[&'a WorkUnit], items: &ByUnit, snapshot: &CognitionSnapshot, output: &mut Vec<Edition>) {
        let (mut facts, mut scripts) = (BTreeMap::new(), BTreeMap::new());
        // A recheck changes what the reader needs to do. Keep it in both the
        // headline and the first next step even with several feature results.
        let mut note = |kind, title, detail, step| {
            facts.insert((kind != Kind::Test, kind, title), (detail, step));
        };
        let (mut fixed, mut resolved) = (std::mem::take(&mut self.carried), vec![]);
        for &u in round {
            let notify = u.mode != WorkUnitMode::Learning;
            if notify {
                let mut failures = self.new_failures(u, &mut fixed);
                for item in items.get(&u.id).into_iter().flatten() {
                    if !failures.is_empty() && item.verification == Verification::Failed {
                        let reading = failure(item.category, &failures, failures.len() == 1 && self.cleared.contains(&failures[0]));
                        output.push(entry(u, &item.brief_id, u.end_at, reading));
                        let (index, open) = (output.len() - 1, std::mem::take(&mut failures));
                        self.groups.push(Group { index, original: open.clone(), open });
                    }
                    output.extend(alert(u, item, snapshot));
                }
            }
            let base = u.change_set.base_ref.as_deref();
            if let Some(r) = u.change_set.complete_review().filter(|_| base.is_some()) {
                let restored = self.missing.iter().filter(|(key, (_, prior))| *prior == base && r.manifest_rechecks.get(key.0) == Some(&true));
                scripts.extend(restored.map(|(&key, _)| (key, "恢复")));
            }
            for (_, finding) in observations(u) {
                use Kind::*;
                let kind = finding.kind;
                for (path, step, verb) in finding.entries() {
                    scripts.insert((path, step), verb);
                    if verb == "移除" && notify {
                        self.missing.entry((path, step)).or_insert_with(|| {
                            output.push(removal(u, step));
                            (output.len() - 1, base)
                        });
                    }
                }
                let (title, impact, check) = match kind {
                    Display | Action | Visibility | ReadingFilter => kind.guide(),
                    Automation => match review::verified_step(&finding.title) {
                        Some(guide) => guide,
                        None => continue,
                    },
                    Scenario | Stream => review::verified_case(&finding.title).unwrap_or_else(|| kind.guide()),
                    _ => continue,
                };
                note(kind, title.to_owned(), impact.to_string(), check);
            }
        }
        for (step @ (_, (key, purpose, check)), verb) in scripts.into_iter().filter(|(_, v)| *v != "移除") {
            let (guard, restored) = (release(key), self.missing.remove(&step));
            let (title, detail) = if let Some(tool) = guard {
                (format!("{tool} 包已恢复发布限制"), format!("清单重新设置了 {purpose}，尚未核对实际发布记录。"))
            } else {
                let verb = if restored.is_some() { "恢复" } else { verb };
                (format!("{verb}了 {key} 脚本"), format!("{purpose}可以用 {key} 入口，执行结果仍需核对。"))
            };
            if let Some((idx, _)) = restored.filter(|(idx, _)| self.missing.values().all(|&(i, _)| output[i].id != output[*idx].id)) {
                let result = if guard.is_some() { title.clone() } else { format!("{key} 入口已恢复") };
                let reading = Reading::selected(result, &detail, check, "已对照同一项目清单的两次变更。");
                resolved.push(Edition { category: "已恢复", reading, ..output[idx].clone() });
            }
            note(Kind::Script, title, detail, check);
        }
        let last = round.last().unwrap();
        self.finish(facts, fixed, resolved, output, |reading| entry(last, "report", last.end_at + QUIET, reading));
    }

    fn finish(
        &mut self, mut facts: Facts, fixed: BTreeSet<CheckKey>, resolved: Vec<Edition>, output: &mut Vec<Edition>,
        report: impl FnOnce(Reading) -> Edition,
    ) {
        if !fixed.is_empty() {
            self.cleared.extend(&fixed);
            let title = format!("{}已通过", subject(fixed.iter().copied()));
            let (detail, action) = if self.pending.open.is_empty() {
                (format!("此前的失败项都已完成复查{}。", labels(fixed.iter().copied(), "")), "合并前确认其余必需检查的结果。")
            } else {
                let (message, step) = remaining(self.pending.open.keys().copied());
                (format!("{message}。"), step)
            };
            facts.insert((false, Kind::Test, title), (detail, action));
        }
        return_if!(facts.is_empty());
        let next = facts.values().map(|(_, action)| *action).unique().take(2).join("\n");
        // Show both outcomes for a pair. Longer rounds lead with one result.
        let named = if facts.len() > 2 { 1 } else { facts.len() };
        let first = facts.keys().take(named).map(|(.., t)| t).join("，");
        let title = if facts.len() > named { format!("{first}，另有 {} 项进展", facts.len() - named) } else { first };
        let lead = facts
            .iter()
            .enumerate()
            .map(|(i, ((.., what), (why, _)))| if i < named { why.clone() } else { format!("{what}。{why}") })
            .join("\n\n");
        let basis = match (facts.keys().any(|(_, k, _)| matches!(k, Kind::Scenario | Kind::Stream)), facts.len(), fixed.is_empty()) {
            (true, ..) => "新测试包含对应的检查条件。是否运行成功，还要看测试报告。",
            (_, 1, false) => "已对照同一会话中的命令与退出状态，结果只覆盖所列检查。",
            (_, _, false) => "已对照本轮变更和原命令的退出状态。复查结果只覆盖所列检查。",
            _ => "已对照本轮工作区的变更记录。",
        };
        let mut report = report(Reading::selected(title, &lead, &next, basis));
        report.resolved = resolved;
        self.groups.retain_mut(|g| {
            let before = g.open.len();
            g.open.retain(|cmd| !fixed.contains(cmd));
            when!(g.open.len() != before => report.resolved.push(output[g.index].rechecked(&g.original, &g.open)));
            !g.open.is_empty()
        });
        output.push(report);
    }
}

queries! { release(key: &str) -> Option<&'static str> = match key { "private" => Some("npm"), "publish" => Some("Cargo"), _ => None, }; }

fn removal(u: &WorkUnit, (key, purpose, check): review::Script) -> Edition {
    if let Some(tool) = release(key) {
        let (_, impact, next) = Kind::Publish.guide();
        let (title, basis) = (format!("这个 {tool} 包还要禁止发布吗？"), format!("同名包的清单不再设置 {purpose}。"));
        return entry(u, key, u.end_at, Reading::selected(title, impact, next, &basis));
    }
    let title = match key {
        "test" | "lint" | "typecheck" => format!("检查入口 {key} 已移除"),
        _ => format!("{key} 已移除，要保留旧入口吗？"),
    };
    let risk = format!("如果{purpose}仍调用 {key}，这一步可能中断。");
    entry(u, key, u.end_at, Reading::selected(title, &risk, check, "清单对比确认原入口已消失，未执行脚本。"))
}

// Compaction and delivery must agree about when a recovery can be released.
// A tool event can extend the round without producing a new WorkUnit yet.
fn deadline(due: Time, active: Option<&(i64, i64)>) -> Time {
    active
        .filter(|(start, _)| *start < due.timestamp())
        .and_then(|(_, last)| Time::from_timestamp(last.saturating_add(QUIET), 0))
        .unwrap_or(due)
        .max(due)
}

#[cfg(test)]
pub(super) fn build(snapshot: &CognitionSnapshot, items: &[BriefItem]) -> Vec<Edition> {
    build_for(&Project::default(), snapshot, items)
}

pub(super) fn build_for(project: &Project, snapshot: &CognitionSnapshot, items: &[BriefItem]) -> Vec<Edition> {
    let mut output = vec![];
    let index = items.iter().filter(|i| i.correction_of.is_none()).filter_map(|i| Some((i.source_refs.first()?, i))).into_group_map();
    let mut sessions = units(snapshot).map(|(u, _)| u).into_group_map_by(|u| (session_id(u), u.mode == WorkUnitMode::Learning));
    let mut prior = HashMap::<_, Session>::new();
    let history = &snapshot.project.checks;
    for p in &history.passed {
        let session = prior.entry((p.session.clone(), false)).or_default();
        session.pending.passed.insert(p.key, p.latest_completion());
        when!(p.rechecked => session.cleared.insert(p.key));
    }
    for g in history.groups.iter().filter(|g| !history.digests.contains_key(&g.session)) {
        let id = (g.session.clone(), false);
        sessions.entry(id.clone()).or_default();
        prior.entry(id).or_default().resume(&snapshot.project_key, g, &mut output);
    }
    for session in history.digests.keys() {
        sessions.entry((session.clone(), false)).or_default();
    }
    for (id, mut units) in sessions.into_iter().sorted_by(|a, b| a.0.cmp(&b.0)) {
        units.sort_by_key(|u| (u.end_at, u.start_at));
        let mut session = prior.remove(&id).unwrap_or_default();
        if !id.1
            && let Some(mut digest) = history.digests.get(&id.0).cloned()
        {
            let continues = units.first().is_some_and(|u| same_round(digest.through, u));
            let due = Time::from_timestamp(digest.through + QUIET, 0).unwrap();
            let release = deadline(due, project.holds.lock().get(&id.0));
            if !continues && snapshot.project.cursor.as_ref().is_some_and(|c| c.at >= release.timestamp()) {
                digest.settle();
            }
            for g in &digest.groups {
                session.resume(&snapshot.project_key, g, &mut output)
            }
            for key in &digest.fixed {
                session.pending.open.remove(key);
            }
            if continues {
                session.carried = digest.fixed;
            } else if !digest.fixed.is_empty() {
                // Other sessions may evict every turn before this retry's
                // deadline. Keep its original revision until the compacted
                // prefix itself has advanced beyond the quiet period.
                session.finish(Facts::new(), digest.fixed, vec![], &mut output, |reading| Edition {
                    id: edition_id(&format!("proj_{}", snapshot.project_key), &digest.unit, "report"),
                    unit: digest.unit,
                    due,
                    category: "进展汇总",
                    session: id.0.clone(),
                    resolved: vec![],
                    reading,
                });
            }
        }
        units.chunk_by(|prev, u| same_round(prev.end_at, u)).for_each(|round| session.round(round, &index, snapshot, &mut output));
    }
    // Archived rows are restored before the live sessions. With tied
    // timestamps, their insertion order must not change the feed digest.
    output.sort_by(|a, b| (Reverse((a.due, a.urgent())), &a.id).cmp(&(Reverse((b.due, b.urgent())), &b.id)));
    // A workspace can have several packages which dropped the same entry.
    output.into_iter().unique_by(|e| e.id.clone()).collect()
}

records! {runtime pub(super) struct Plan<'a> { pub ready: Vec<&'a Edition>, pub next: Option<Time> } }

impl Plan<'_> {
    pub fn preview(&self, path: String, repo: Option<&str>) -> Value {
        json!({"path":path,"repo":repo,"selected":true,"count":self.ready.len(),"next":self.next,
            "sample":self.ready.first().map(|e| format!("{}\n{}", e.reading.title,e.reading.description()))})
    }

    queries! { pub xml(&self, alias: &str) -> String =
    rss::render(alias, self.ready.iter().map(|e| (e.id.as_str(), e.due, e.category, e.reading.feed()))); }
}

impl Project {
    pub(super) fn plan<'a>(&self, book: &'a Book, now: Time) -> Plan<'a> {
        let holds = self.holds.lock();
        let (mut plan, mut resolved) = (Plan::default(), BTreeMap::new());
        for e in book.mobile.iter().filter(|e| !e.learning() || book.preferences.learning) {
            let due = if e.urgent() { e.due } else { deadline(e.due, holds.get(&e.session)) };
            if due > now {
                plan.next = Some(plan.next.unwrap_or(due).min(due));
            } else {
                // Mobile editions are newest first. Keep the latest released
                // status even when an earlier digest updated the same GUID.
                for item in &e.resolved {
                    resolved.entry(&item.id).or_insert(item);
                }
                plan.ready.push(e);
            }
        }
        // A corrected check can have a later timestamp than its round's digest.
        plan.ready.iter_mut().for_each(|item| *item = resolved.get(&item.id).copied().unwrap_or(item));
        if plan.ready.len() > 50 {
            // Keep unresolved checks ahead of routine reports for selection,
            // then restore chronological order for existing feed readers.
            plan.ready.sort_by_key(|e| !e.urgent());
            plan.ready.truncate(50);
            plan.ready.sort_by_key(|e| Reverse((e.due, e.urgent())));
        }
        plan
    }
}

impl Briefings {
    // Keep only the newest uninterrupted stretch of activity per session. Replay
    // the same timestamps at startup to restore pending deadlines without text.
    pub(crate) fn activity(&self, key: &str, session: &str, from: i64, at: i64) {
        let Some(p) = self.projects.read().get(key).cloned() else { return };
        let mut active = p.holds.lock();
        active.retain(|_, (_, last)| last.saturating_add(QUIET) > from);
        let (start, last) = active.entry(short_id(session, 32)).or_insert((from, at));
        if *start < at.saturating_add(QUIET) {
            *start = (*start).min(from);
            *last = (*last).max(at);
        }
    }
}
