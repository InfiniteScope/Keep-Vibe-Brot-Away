//! Only structured observations cross the publication boundary. Free text from
//! events, file names, commands, Insight prose and model output never enters a renderer.
use super::*;
use chrono::{DateTime, Local, NaiveDate};
use review::Kind as Observation;

pub(super) type Time = DateTime<Utc>;

queries! {
    pub(super) day(time: Time, zone: Option<Tz>) -> NaiveDate =
        zone.map_or_else(|| time.with_timezone(&Local).date_naive(), |tz| time.with_timezone(&tz).date_naive());
    pub(super) hex(s: &str, len: usize) -> bool = s.len() == len && s.bytes().all(|c| c.is_ascii_hexdigit());
    pub(super) source(s: &str, prefix: &str) -> bool = s.strip_prefix(prefix).is_some_and(|id| hex(id, 16));
}

catalog!(#[serde(rename_all = "lowercase")] pub(super) enum Verification, labels -> (&'static str, &'static str) {
    Unknown => ("unknown", "未知"), Passed => ("passed", "通过"), Failed => ("failed", "失败"),
});

guides!(pub(crate) enum Topic {
    Risk => "事件中有待核对的风险信号", "事件标记只能提示检查方向，尚不能确认缺陷。", "定位相关事件，核对外部调用、异常处理或遗留标记。";
    Configuration => "依赖、构建或运行配置", "已有环境能运行，不代表新环境也能安装或构建。", "核对清单和锁文件，再用干净环境检查安装与构建。";
    Authentication => "登录与身份验证", "登录流程可能受影响。", "核对登录成功、失败和会话过期用例。";
    Interface => "界面与交互", "页面显示或操作流程可能受影响。", "打开受影响的页面，走一遍主要操作。";
    Storage => "数据存储", "已有数据的读取或保存可能受影响。", "用已有样本检查读写与恢复。";
    Network => "网络接口", "调用方可能受到接口变化影响。", "核对请求、返回值和异常分支。";
    Adapter => "适配器", "事件采集范围或顺序可能变化。", "用一次完整回合核对适配器上报。";
    Source => "项目源码", "具体行为影响仍需结合差异确认。", "对照差异核对受影响的用例。";
    Tests => "测试文件", "检查范围可能变化。", "核对用例和断言是否覆盖预期行为。";
    Documentation => "项目文档", "使用说明可能变化。", "对照当前实现复核说明。";
    Checks => "本轮检查", "结果只适用于引用的检查。", "核对对应的执行记录。";
});

// Test whole path components. A more specific match wins even if it occurs later in a path.
fn classify<T, const N: usize>(path: &str, rules: [(T, &str); N]) -> Option<T> {
    let parts = path.split(['/', '\\', '.', '-', '_']);
    rules.into_iter().find_map(|(kind, words)| words.split_ascii_whitespace().any(|w| parts.clone().contains(&w)).then_some(kind))
}

queries! { in Topic;
    file(path: &str) -> Option<Self> = {
        use Topic::*;
        let lower = path.replace('\\', "/").to_ascii_lowercase();
        let p = lower.as_str();
        return_if!(insight::is_decision_file(p), Some(Configuration));
        return_if!(p.ends_with(".md") || p.ends_with(".rst"), Some(Documentation));
        return_if!(insight::is_test_file(p), Some(Tests));
        classify(p, [
            (Tests, "test tests spec"), (Authentication, "auth login signin authentication"),
            (Adapter, "adapters adapter hooks"), (Interface, "ui components views vue css html tsx jsx"),
            (Storage, "db database store storage sql"), (Network, "http api network"), (Source, "mjs cjs sh ps1 cmd rb php"),
        ]).or_else(|| insight::is_source_file(p).then_some(Source))
    };
}

catalog!(enum Focus, label -> &'static str {
    Guide => "使用指南", Spec => "设计说明", Dependency => "依赖清单", Build => "构建与发布",
    Migration => "数据迁移", Interface => "桌面窗口", Settings => "设置", Queue => "调度",
    Events => "事件采集", Model => "模型调用", Storage => "持久化", Test => "用例",
});

queries! { in Focus;
    of(path: &str) -> Option<Self> = {
        use Focus::*;
        let p = path.to_ascii_lowercase();
        classify(&p, [
            (Guide, if p.ends_with(".md") { "readme guide handover adapters" } else { "" }),
            (Spec, "rfc spec initprompt architecture"), (Dependency, "cargo package requirements pyproject lock"),
            (Build, "workflows dockerfile build release ci"), (Migration, "migration migrations"),
            (Settings, "settings settingsview preferences"), (Interface, "capsulepanel capsuledot tray windows"),
            (Queue, "queue gate scheduler"), (Events, "events hook bridge watcher notify"), (Model, "llm prompt providers"),
            (Storage, "store persistence database cache"), (Test, "tests specs"),
        ])
    };
}

fn brief_id(unit: &WorkUnit, category: Topic) -> String {
    let seed = serde_json::to_vec(&(&unit.project_id, &unit.session_id, &unit.id, category)).unwrap();
    format!("brief-{}", short_id(seed, 24))
}

/// Preserve the existing feed GUID when the original file evidence ages out.
pub(crate) fn check_brief(u: &WorkUnit) -> (String, Topic) {
    let category = gather(u, std::iter::empty(), None).into_iter().find(|(_, g)| !g.checks.is_empty()).map_or(Topic::Checks, |(t, _)| t);
    (brief_id(u, category), category)
}

// Keep the narrow projection on disk as well. On startup we reconstruct it
// from cognition.json before making any channel available.
records! { projection #[derive(Debug, PartialEq, Eq)] pub(super) struct BriefItem
    from WorkUnit::draft(&self, category: Topic, evidence: Evidence<'_>, time: Time, zone: Option<Tz>) {
        let Evidence { files, events, insights, risk, signals, observation, checks: statuses } = evidence;
        let selected = self.change_set.files.iter().filter(|f| files.contains(f.path.as_str()));
        let stats: BTreeMap<_, _> = selected.map(|f| (&f.path, (f.additions, f.deletions, f.hunks))).collect();
        let hash = blake3::hash(&serde_json::to_vec(&(&stats, events, &statuses)).unwrap());
        let (additions, deletions, unmeasured) = crate::workunit::line_totals(stats.values().map(|&(a, d, _)| (a, d)));
        let source_refs = std::iter::once(self.id.clone()).chain(insights.into_iter().map(str::to_owned)).collect();
    } {
        pub brief_id: String = brief_id(self,category), pub project_id: String = self.project_id.clone(),
        pub revision: u32 = 1, pub published_at: Time = time, pub updated_at: Time = time, pub archive_day: NaiveDate = day(time, zone),
        pub source_refs: Vec<String>, pub verification: Verification = verification(&statuses), pub category: Topic,
        #[serde(default, skip_serializing_if = "Option::is_none")] observation: Option<Observation>,
        pub learning: bool = self.mode == WorkUnitMode::Learning,
        scope: ChangeScope = if files.is_empty() { ChangeScope::Unavailable } else { self.change_set.scope },
        files: usize = files.len(), additions: u64, deletions: u64, unmeasured: usize,
        focus: BTreeSet<Focus> = files.iter().filter_map(|f| Focus::of(f)).collect(), checks: usize = statuses.len(),
        pub(super) risk: RiskLevel, pub(super) signals: BTreeSet<RiskSignal>,
        evidence_hash: String = hash.to_hex().to_string(), pub correction_of: Option<String> = None,
        #[serde(default,skip_serializing_if="std::ops::Not::not")] retained:bool=false,
        #[serde(default,skip_serializing_if="std::ops::Not::not")] pub rechecked:bool=false,
    }
}

records! { view derive(Clone, PartialEq, Eq, Debug) pub(super) struct Reading {
    pub title: String, pub summary: String, pub impact: &'static str, pub next_action: String, pub evidence_summary: String,
} }

impl BriefItem {
    fn retained(key: &str, g: &crate::project_state::checks::OpenFailure, zone: Option<Tz>) -> Option<Self> {
        let time = Time::from_timestamp(g.at, 0)?;
        let evidence_hash = short_id(serde_json::to_vec(&g.open).ok()?, 64);
        Some(Self {
            brief_id: g.brief_id.clone(),
            project_id: format!("proj_{key}"),
            category: Topic::Checks,
            published_at: time,
            updated_at: time,
            revision: 1,
            archive_day: day(time, zone),
            source_refs: vec![g.unit.clone()],
            verification: Verification::Failed,
            observation: None,
            learning: false,
            scope: ChangeScope::Unavailable,
            files: 0,
            additions: 0,
            deletions: 0,
            unmeasured: 0,
            focus: BTreeSet::new(),
            checks: g.open.len(),
            risk: RiskLevel::P2,
            signals: BTreeSet::new(),
            evidence_hash,
            correction_of: None,
            retained: true,
            rechecked: false,
        })
    }
    queries! {
        pub pending(&self) -> bool = !self.learning && (matches!(self.category, Topic::Risk | Topic::Configuration)
            || self.verification == Verification::Failed && !self.rechecked
            || self.verification == Verification::Unknown && self.category != Topic::Documentation);
        pub reading(&self) -> Reading = self.compose(false);
        // RSS and QQ keep the check status separate and file counts out of the headline.
        pub feed_reading(&self) -> Reading = self.compose(true);
        pub check_sentence(&self) -> &'static str = match self.verification {
            Verification::Failed if self.rechecked => "当时有失败记录，后来已在相同范围复查通过。",
            Verification::Failed => "引用的检查中有失败记录。",
            Verification::Passed => "仅引用的检查已通过。",
            Verification::Unknown if self.checks > 0 => "记录到测试命令，结果未知。",
            Verification::Unknown => "检查结果未知。",
        };
    }

    fn compose(&self, compact_title: bool) -> Reading {
        let subject = self.category.guide().0;
        let (headline, impact, action) = self.observation.map(Observation::guide).unwrap_or_else(|| self.category.guide());
        let (title, mut summary, evidence) = match self.category {
            Topic::Risk if !self.signals.is_empty() => {
                let signals = self.signals.iter().map(|s| s.guide().0).join("、");
                (format!("待核对 · {signals}"), "适配器在事件中标记了这些信号。".into(), "事件标记")
            }
            Topic::Risk => (subject.to_string(), "事件记录带有需要复核的标记。".into(), "事件标记"),
            Topic::Checks if self.retained => {
                ("早期检查仍待复查".into(), format!("仍有 {} 项失败未见对应的通过记录。", self.checks), "保留的检查摘要，原回合已移出近期记录")
            }
            Topic::Checks => (subject.to_string(), format!("本次记录涉及 {} 项检查。", self.checks), "命令记录"),
            _ => {
                let (verb, scope) = match self.scope {
                    ChangeScope::AgentEvents => ("写入事件提及", "事件声明，尚无对应的完整快照"),
                    ChangeScope::PartialWorktreeAtTurnEnd => ("快照中出现", "部分快照，无法判断修改归属"),
                    _ => ("快照中出现", "工作区快照，无法判断修改归属"),
                };
                let focus = self.focus.iter().take(2).map(|f| f.label()).join("、");
                let title = match (self.observation, focus.is_empty()) {
                    (Some(_), _) => headline.into(),
                    (_, false) => format!("{subject} · {focus}"),
                    _ if compact_title => subject.into(),
                    _ => format!("{subject} · {} 个文件", self.files),
                };
                let Self { files, unmeasured, additions, deletions, .. } = self;
                let stats = if unmeasured < files { format!("，已统计 +{additions} / −{deletions} 行") } else { String::new() };
                let unknown = if *unmeasured > 0 { format!("，{unmeasured} 个文件行数未知") } else { String::new() };
                (title, format!("{verb} {files} 个相关文件{stats}{unknown}。"), scope)
            }
        };
        when!(self.checks > 0 && !compact_title => summary.push_str(self.check_sentence()));
        let (learning, correction) = (if self.learning { "学习 · " } else { "" }, if self.correction_of.is_some() { "更正 · " } else { "" });
        let (title, mut evidence_summary) = (format!("{learning}{correction}{title}"), evidence.to_owned());
        when!(self.checks > 0 && self.category != Topic::Checks => evidence_summary.push_str(&format!(" · 同一工作单元的 {} 项检查", self.checks)));
        let next_action = match self.verification {
            Verification::Failed if self.rechecked => "复查只覆盖对应检查，后续改动需另行核对。",
            Verification::Failed => "先查看失败用例或命令的首条报错。",
            Verification::Unknown if self.checks > 0 => "先核对对应的测试报告，再判断影响。",
            _ => action,
        };
        Reading { title, summary, impact, next_action: next_action.into(), evidence_summary }
    }

    pub fn description(&self) -> String {
        let r = self.feed_reading();
        let correction = self.correction_of.as_ref().map(|id| format!("更正原条目 {id}。\n")).unwrap_or_default();
        format!(
            "{correction}变更　{}\n影响　{}\n检查　{}\n\n下一步　{}\n依据　{}。",
            r.summary,
            r.impact,
            self.check_sentence(),
            r.next_action,
            r.evidence_summary
        )
    }

    fn priority(&self) -> (bool, bool, Reverse<u8>, Reverse<Time>, &str) {
        use Observation::*;
        let interactive = matches!(self.observation, Some(Display | Visibility | ReadingFilter | Action | Toggle | Rename));
        let weight = match self.risk {
            RiskLevel::P0 => 6,
            RiskLevel::P1 => 5,
            _ if self.verification == Verification::Failed => 4,
            RiskLevel::P2 => 3,
            RiskLevel::Info => 1 + u8::from(interactive),
        };
        (self.learning, !self.pending(), Reverse(weight), Reverse(self.updated_at), &self.brief_id)
    }
}

#[cfg(test)]
pub(super) fn today(items: &[BriefItem], now: Time, zone: Option<Tz>) -> Vec<&BriefItem> {
    let date = day(now, zone);
    items.iter().filter(|i| day(i.updated_at, zone) == date).collect()
}

fn verification(checks: &[TestStatus]) -> Verification {
    return_if!(checks.contains(&TestStatus::Failed), Verification::Failed);
    let passed = !checks.is_empty() && checks.iter().all(|s| *s == TestStatus::Passed);
    if passed { Verification::Passed } else { Verification::Unknown }
}

records! { runtime struct Evidence<'a> {
    checks: Vec<TestStatus>, observation: Option<Observation>, signals: BTreeSet<RiskSignal>,
    files: BTreeSet<&'a str>, events: BTreeSet<&'a str>, insights: BTreeSet<&'a str>, risk: RiskLevel,
} }

pub(super) fn observations(unit: &WorkUnit) -> impl Iterator<Item = (Topic, &crate::workunit::review::Item)> {
    let changes = &unit.change_set;
    changes.complete_review().filter(|_| !changes.formatting_only).into_iter().flat_map(|r| r.workspace_items()).filter_map(move |item| {
        return_if!(!item.sources.iter().all(|s| changes.files.iter().any(|f| f.path == s.path)), None);
        Some((Topic::file(&item.sources.first()?.path)?, item))
    })
}

fn gather<'a>(
    unit: &'a WorkUnit, insights: impl Iterator<Item = &'a Insight>, replay: Option<BTreeMap<&'a str, TestStatus>>,
) -> BTreeMap<Topic, Evidence<'a>> {
    let (mut topics, changes) = (BTreeMap::<Topic, Evidence>::new(), &unit.change_set);
    let valid_files = changes.scope != ChangeScope::Unavailable && !changes.formatting_only;
    if changes.review.is_some() {
        for (topic, item) in observations(unit) {
            let group = topics.entry(topic).or_default();
            group.observation.get_or_insert(item.kind);
            group.files.extend(item.sources.iter().map(|s| s.path.as_str()));
        }
    } else if valid_files {
        for (topic, path) in changes.files.iter().filter_map(|f| Some((Topic::file(&f.path)?, f.path.as_str()))) {
            topics.entry(topic).or_default().files.insert(path);
        }
    }
    let checks = replay.unwrap_or_else(|| unit.checks().map(|t| (t.evidence.as_str(), t.status)).collect());
    let target = |t: &Topic| !matches!(t, Topic::Risk | Topic::Documentation | Topic::Configuration);
    let checked = topics.keys().copied().filter(target).exactly_one().unwrap_or(Topic::Checks);
    if !checks.is_empty() {
        let group = topics.entry(checked).or_default();
        group.events.extend(checks.keys());
        group.checks.extend(checks.values());
    }
    for i in insights {
        use InsightType::*;
        for e in &i.evidence {
            let key = e.reference.as_str();
            let linked = match (i.kind, e.kind) {
                (Risk, EvidenceKind::Event) if !key.is_empty() && unit.events.contains(&e.reference) => {
                    let risk = topics.entry(Topic::Risk).or_default();
                    risk.events.insert(key);
                    risk.signals.extend(&i.risk_signals);
                    Some(risk)
                }
                (TestGap, EvidenceKind::Test) if checks.contains_key(key) => topics.get_mut(&checked),
                (Explain | Decision | TestGap, EvidenceKind::File) => {
                    Topic::file(key).and_then(|t| topics.get_mut(&t)).filter(|g| g.files.contains(key))
                }
                _ => None,
            };
            let Some(group) = linked else { continue };
            group.insights.insert(&i.id);
            when!(i.kind != Explain => group.risk = group.risk.max(i.risk_level));
        }
    }
    topics
}

pub(super) fn units(snapshot: &CognitionSnapshot) -> impl Iterator<Item = (&WorkUnit, Time)> {
    snapshot.work_units.iter().filter_map(move |u| {
        return_if!(!crate::project_state::checks::eligible(u, &snapshot.project_key), None);
        Some((u, Time::from_timestamp(u.end_at, 0)?))
    })
}

/// Rebuild only verifiable items in the current cognition window. Previous
/// versions supply identity metadata, never output text or evidence.
pub(super) fn rebuild(snapshot: &CognitionSnapshot, old: &[BriefItem], zone: Option<Tz>) -> Vec<BriefItem> {
    let saved = Time::from_timestamp_millis(snapshot.saved_at);
    let previous: BTreeMap<_, _> = old.iter().map(|i| (&i.brief_id, i)).collect();
    let corrections: BTreeMap<_, _> = old.iter().filter_map(|i| Some((i.correction_of.as_ref()?, i))).collect();
    let mut result = BTreeMap::new();
    let related = snapshot.insights.iter().filter(|i| source(&i.id, "ins_")).into_group_map_by(|i| &i.work_unit_id);
    let mut checks = snapshot.briefing_checks();
    let drafts = units(snapshot).flat_map(|(u, at)| {
        let evidence = gather(u, related.get(&u.id).into_iter().flatten().copied(), checks.events.remove(u.id.as_str()));
        evidence.into_iter().map(move |(k, v)| u.draft(k, v, at, zone))
    });
    let stamp = |i: &BriefItem| (i.revision, i.published_at, i.archive_day);
    let current = snapshot.unresolved();
    let retained = current
        .groups
        .iter()
        .filter(|g| !snapshot.work_units.iter().any(|u| u.id == g.unit))
        .filter_map(|g| BriefItem::retained(&snapshot.project_key, g, zone));
    for mut item in drafts.chain(retained) {
        item.rechecked =
            item.verification == Verification::Failed && item.source_refs.first().is_some_and(|id| checks.rechecked.contains(id.as_str()));
        if let Some(&prior) = previous.get(&item.brief_id) {
            (item.revision, item.published_at, item.archive_day) = stamp(prior);
            item.updated_at = prior.updated_at;
            let changed = &item != prior;
            item.revision = prior.revision.saturating_add(u32::from(changed));
            when!(changed && !item.retained => item.updated_at = saved.unwrap_or(item.updated_at).max(item.updated_at));
            let correction = item.verification != prior.verification
                && (prior.verification != Verification::Unknown || item.verification == Verification::Failed);
            let last = corrections.get(&item.brief_id);
            if correction || last.is_some() {
                let id = item.brief_id.clone();
                let (brief_id, revision, published_at, archive_day) = match last.filter(|_| !correction) {
                    Some(last) => {
                        let (n, time, date) = stamp(last);
                        (last.brief_id.clone(), n.saturating_add(u32::from(changed)), time, date)
                    }
                    None => (format!("{id}-c{}", item.revision), 1, item.updated_at, day(item.updated_at, zone)),
                };
                let notice = BriefItem { brief_id, revision, published_at, archive_day, correction_of: Some(id), ..item.clone() };
                result.insert(notice.brief_id.clone(), notice);
            }
        }
        result.insert(item.brief_id.clone(), item);
    }
    result.into_values().sorted_by(|a, b| a.priority().cmp(&b.priority())).collect()
}
