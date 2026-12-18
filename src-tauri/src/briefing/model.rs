//! Only structured observations cross the publication boundary. Free text from
//! events, file names, commands, Insight prose and model output never enters a renderer.
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Local, NaiveDate, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};

use crate::cognition_store::CognitionSnapshot;
use crate::insight::{self, EvidenceKind, Insight, InsightType, RiskLevel, RiskSignal};
use crate::workunit::review::Kind as Observation;
use crate::workunit::{ChangeScope, TestStatus, WorkUnit, WorkUnitMode};

pub(super) type Time = DateTime<Utc>;

pub(super) fn day(time: Time, zone: Option<Tz>) -> NaiveDate {
    match zone {
        Some(tz) => time.with_timezone(&tz).date_naive(),
        None => time.with_timezone(&Local).date_naive(),
    }
}

pub(super) fn hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|c| c.is_ascii_hexdigit())
}

fn source(s: &str, prefix: &str) -> bool {
    s.strip_prefix(prefix).is_some_and(|id| hex(id, 16))
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
#[serde(rename_all = "lowercase")]
pub(super) enum Verification {
    Unknown,
    Passed,
    Failed,
}

impl Verification {
    pub fn label(self) -> &'static str {
        match self {
            Self::Unknown => "未知",
            Self::Passed => "通过",
            Self::Failed => "失败",
        }
    }
    pub fn code(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Passed => "passed",
            Self::Failed => "failed",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Topic {
    Risk,
    Configuration,
    Authentication,
    Interface,
    Storage,
    Network,
    Adapter,
    Source,
    Tests,
    Documentation,
    Checks,
}

impl Topic {
    fn file(path: &str) -> Option<Self> {
        let path = path.replace('\\', "/").to_ascii_lowercase();
        let parts = path.split(['/', '.', '-', '_']).collect::<Vec<_>>();
        let has = |words: &[&str]| parts.iter().any(|part| words.contains(part));
        if insight::is_decision_file(&path)
            || path.starts_with(".github/workflows/")
            || path.starts_with("migrations/")
        {
            Some(Self::Configuration)
        } else if path.ends_with(".md") || path.ends_with(".rst") {
            Some(Self::Documentation)
        } else if insight::is_test_file(&path) || has(&["test", "tests", "spec"]) {
            Some(Self::Tests)
        } else if has(&["auth", "login", "signin", "authentication"]) {
            Some(Self::Authentication)
        } else if has(&["adapters", "adapter", "hooks"]) {
            Some(Self::Adapter)
        } else if has(&[
            "ui",
            "components",
            "views",
            "vue",
            "css",
            "html",
            "tsx",
            "jsx",
        ]) {
            Some(Self::Interface)
        } else if has(&["db", "database", "store", "storage", "sql"]) {
            Some(Self::Storage)
        } else if has(&["http", "api", "network"]) {
            Some(Self::Network)
        } else if insight::is_source_file(&path)
            || has(&["mjs", "cjs", "sh", "ps1", "cmd", "rb", "php"])
        {
            Some(Self::Source)
        } else {
            None
        }
    }

    fn subject(self) -> &'static str {
        match self {
            Self::Risk => "事件中有待核对的风险信号",
            Self::Configuration => "依赖、构建或运行配置",
            Self::Authentication => "登录与身份验证",
            Self::Interface => "界面与交互",
            Self::Storage => "数据存储",
            Self::Network => "网络接口",
            Self::Adapter => "适配器",
            Self::Source => "项目源码",
            Self::Tests => "测试文件",
            Self::Documentation => "项目文档",
            Self::Checks => "记录到测试命令",
        }
    }

    fn guidance(self) -> (&'static str, &'static str) {
        match self {
            Self::Risk => (
                "事件标记只能提示检查方向，尚不能确认缺陷。",
                "定位相关事件，核对外部调用、异常处理或遗留标记。",
            ),
            Self::Configuration => (
                "已有环境能运行，不代表新环境也能安装或构建。",
                "核对清单和锁文件，再用干净环境检查安装与构建。",
            ),
            Self::Authentication => ("登录流程可能受影响。", "核对登录成功、失败和会话过期用例。"),
            Self::Interface => (
                "页面显示或操作流程可能受影响。",
                "打开受影响的页面，走一遍主要操作。",
            ),
            Self::Storage => (
                "已有数据的读取或保存可能受影响。",
                "用已有样本检查读写与恢复。",
            ),
            Self::Network => (
                "调用方可能受到接口变化影响。",
                "核对请求、返回值和异常分支。",
            ),
            Self::Adapter => (
                "事件采集范围或顺序可能变化。",
                "用一次完整回合核对适配器上报。",
            ),
            Self::Source => (
                "具体行为影响仍需结合差异确认。",
                "对照差异核对受影响的用例。",
            ),
            Self::Tests => ("检查范围可能变化。", "核对用例和断言是否覆盖预期行为。"),
            Self::Documentation => ("使用说明可能变化。", "对照当前实现复核说明。"),
            Self::Checks => ("结果只适用于引用的检查。", "核对对应的测试报告。"),
        }
    }
}

// Only these fixed descriptions can leave the desktop. In particular, never
// format local control labels, package names, file paths or test identifiers.
fn observation_text(kind: Observation) -> (&'static str, &'static str, &'static str) {
    match kind {
        Observation::Display => (
            "会话列表可显示项目文件夹名",
            "同时运行多个项目时，可以按文件夹名区分各自的进度。",
            "在设置里切换文件夹名显示，核对其他项目的名称是否变化、当前项目是否保持不变。",
        ),
        Observation::Visibility => (
            "不同目录的主会话可以一起看",
            "即使没有待看卡片，也能区分进行中和已结束的项目。",
            "在两个目录各运行一个任务，核对是否同时出现两行状态。",
        ),
        Observation::ReadingFilter => (
            "学习内容在简报中单独显示",
            "启用后可单独阅读学习记录，已授权的渠道也可能包含这些内容。",
            "切换学习选项后先预览设置，核对范围再决定是否保存。",
        ),
        Observation::Toggle => (
            "界面增加了一个可切换的选项",
            "原先固定的行为现在可以在界面中选择。",
            "在桌面变更卡中查看选项名称与预期效果，核对实际行为是否一致。",
        ),
        Observation::Action => (
            "练习可直接查看答案和解析",
            "不确定时可以先看解法，无需先猜一个选项。",
            "在未作答时点查看答案，检查正确选项、解析和依据是否出现。",
        ),
        Observation::Rename => (
            "按钮显示的名称变了",
            "按原文字查找按钮的教程和自动化测试可能对不上。",
            "对照桌面变更卡中的新旧名称，用测试数据检查原操作能否完成。",
        ),
        Observation::Version => (
            "项目清单的版本号已调整",
            "不同打包工具读取的版本号可能不一致，发布状态仍需确认。",
            "对比项目清单、构建产物和应用内显示的版本。",
        ),
        Observation::Timing => (
            "代码里的时间限制发生变化",
            "重复操作的处理方式或暂存内容的有效期可能改变。",
            "在桌面卡片查看具体时长，用测试时钟核对到期前后的行为。",
        ),
        Observation::Stream => (
            "新增测试，检查流式响应的内容是否完整",
            "同一段响应可能分几次抵达。处理分块时如果丢了行或拆开字符，读到的内容就可能不完整。",
            "用相同的示例响应做整段和分块读取，对比行数与拼接后的原文。",
        ),
        Observation::Script => (
            "项目清单里的常用脚本发生变化",
            "原来的开发、构建或检查指令可能找不到入口，或执行不同的步骤。",
            "先对照清单差异和项目说明，核对脚本入口与实际步骤是否一致。",
        ),
        Observation::Scenario => (
            "新增了异常或并发场景的测试",
            "一个容易遗漏的场景现在可以单独复查，执行结果仍需确认。",
            "在桌面变更卡里查看具体场景，在测试环境检查该用例的断言结果。",
        ),
        Observation::Dependency => (
            "依赖清单中的包或版本要求变了",
            "旧缓存可能掩盖新环境中的安装或版本问题。",
            "比对直接依赖和锁文件，在干净环境检查能否按锁文件构建。",
        ),
        Observation::Automation => (
            "自动化工作流增加了一个具名步骤",
            "运行记录中多了一项可以单独检查的结果。",
            "查看匹配该流程的运行记录，核对新步骤有无跳过或失败。",
        ),
        Observation::Test => (
            "代码里增加了测试用例",
            "现在有了可单独复查的场景，仅凭用例声明无法判断是否通过。",
            "按桌面变更卡中的名称筛选，核对实际执行的用例数量与结果。",
        ),
        Observation::Interface => (
            "模块对外声明的函数有变化",
            "调用方可能要更新引用，原有函数也可能只是移到了其他文件。",
            "搜索变动函数的引用，构建调用方并检查相关用例。",
        ),
    }
}

// A closed vocabulary provides context without copying even a basename.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize, Deserialize)]
enum Focus {
    Guide,
    Spec,
    Dependency,
    Build,
    Migration,
    Interface,
    Settings,
    Queue,
    Events,
    Model,
    Storage,
    Test,
}

impl Focus {
    fn of(path: &str) -> Option<Self> {
        let lower = path.to_ascii_lowercase();
        let parts = lower.split(['/', '\\', '.', '-', '_']).collect::<Vec<_>>();
        let has = |keys: &[&str]| parts.iter().any(|s| keys.contains(s));
        if has(&["readme", "guide", "handover", "adapters"]) && lower.ends_with(".md") {
            Some(Self::Guide)
        } else if has(&["rfc", "spec", "initprompt", "architecture"]) {
            Some(Self::Spec)
        } else if has(&["cargo", "package", "requirements", "pyproject", "lock"]) {
            Some(Self::Dependency)
        } else if has(&["workflows", "dockerfile", "build", "release", "ci"]) {
            Some(Self::Build)
        } else if has(&["migration", "migrations"]) {
            Some(Self::Migration)
        } else if has(&["settings", "settingsview", "preferences"]) {
            Some(Self::Settings)
        } else if has(&["capsulepanel", "capsuledot", "tray", "windows"]) {
            Some(Self::Interface)
        } else if has(&["queue", "gate", "scheduler"]) {
            Some(Self::Queue)
        } else if has(&["events", "hook", "bridge", "watcher", "notify"]) {
            Some(Self::Events)
        } else if has(&["llm", "prompt", "providers"]) {
            Some(Self::Model)
        } else if has(&["store", "persistence", "database", "cache"]) {
            Some(Self::Storage)
        } else if has(&["tests", "specs"]) {
            Some(Self::Test)
        } else {
            None
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Guide => "使用指南",
            Self::Spec => "设计说明",
            Self::Dependency => "依赖清单",
            Self::Build => "构建与发布",
            Self::Migration => "数据迁移",
            Self::Interface => "桌面窗口",
            Self::Settings => "设置",
            Self::Queue => "调度",
            Self::Events => "事件采集",
            Self::Model => "模型调用",
            Self::Storage => "持久化",
            Self::Test => "用例",
        }
    }
}

// Keep the narrow projection on disk as well. On startup we reconstruct it
// from cognition.json before making any channel available.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct BriefItem {
    pub brief_id: String,
    pub project_id: String,
    pub revision: u32,
    pub published_at: Time,
    pub updated_at: Time,
    pub archive_day: NaiveDate,
    pub source_refs: Vec<String>,
    pub verification: Verification,
    pub category: Topic,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    observation: Option<Observation>,
    pub learning: bool,
    scope: ChangeScope,
    files: usize,
    additions: u64,
    deletions: u64,
    unmeasured: usize,
    focus: BTreeSet<Focus>,
    checks: usize,
    risk: RiskLevel,
    signals: BTreeSet<RiskSignal>,
    evidence_hash: String,
    pub correction_of: Option<String>,
}

#[derive(Clone, Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub(super) struct Reading {
    pub title: String,
    pub summary: String,
    pub impact: &'static str,
    pub next_action: &'static str,
    pub evidence_summary: String,
}

impl BriefItem {
    pub fn pending(&self) -> bool {
        !self.learning
            && (self.verification == Verification::Failed
                || self.category == Topic::Risk
                || self.category == Topic::Configuration
                || (self.verification == Verification::Unknown
                    && self.category != Topic::Documentation))
    }

    pub fn reading(&self) -> Reading {
        let subject = self.category.subject();
        let observed = self.observation.map(observation_text);
        let (impact, action) = observed
            .map(|(_, impact, check)| (impact, check))
            .unwrap_or_else(|| self.category.guidance());
        let (mut title, summary, evidence) = match self.category {
            Topic::Risk if !self.signals.is_empty() => (
                format!(
                    "待核对 · {}",
                    self.signals
                        .iter()
                        .map(|s| s.label())
                        .collect::<Vec<_>>()
                        .join("、")
                ),
                "适配器在事件中标记了这些信号。".into(),
                "事件标记",
            ),
            Topic::Risk => (
                subject.to_string(),
                "事件记录带有需要复核的标记。".into(),
                "事件标记",
            ),
            Topic::Checks => (
                subject.to_string(),
                format!("本次记录涉及 {} 项检查。", self.checks),
                "命令记录",
            ),
            _ => {
                let (verb, scope) = match self.scope {
                    ChangeScope::AgentEvents => ("写入事件提及", "事件声明，尚无对应的完整快照"),
                    ChangeScope::PartialWorktreeAtTurnEnd => {
                        ("快照中出现", "部分快照，无法判断修改归属")
                    }
                    _ => ("快照中出现", "工作区快照，无法判断修改归属"),
                };
                let focus = self
                    .focus
                    .iter()
                    .take(2)
                    .map(|f| f.label())
                    .collect::<Vec<_>>()
                    .join("、");
                let title = if let Some((title, _, _)) = observed {
                    title.to_owned()
                } else if focus.is_empty() {
                    format!("{subject} · {} 个文件", self.files)
                } else {
                    format!("{subject} · {focus}")
                };
                let mut summary = format!("{verb} {} 个相关文件", self.files);
                if self.unmeasured < self.files {
                    summary.push_str(&format!(
                        "，已统计 +{} / −{} 行",
                        self.additions, self.deletions
                    ));
                }
                if self.unmeasured > 0 {
                    summary.push_str(&format!("，{} 个文件行数未知", self.unmeasured));
                }
                summary.push('。');
                (title, summary, scope)
            }
        };
        if self.correction_of.is_some() {
            title = format!("更正 · {title}");
        }
        if self.learning {
            title = format!("学习 · {title}");
        }
        let mut evidence_summary = evidence.to_owned();
        if self.checks > 0 && self.category != Topic::Checks {
            evidence_summary.push_str(&format!(" · 同一工作单元的 {} 项检查", self.checks));
        }
        let (suffix, next_action) = match self.verification {
            Verification::Failed => ("引用的检查中有失败记录。", "先查看失败用例和对应的报告。"),
            Verification::Passed => ("仅引用的检查已通过。", action),
            Verification::Unknown if self.checks > 0 => (
                "记录到测试命令，结果未知。",
                "先核对对应的测试报告，再判断影响。",
            ),
            Verification::Unknown => ("", action),
        };
        Reading {
            title,
            summary: format!("{summary}{suffix}"),
            impact,
            next_action,
            evidence_summary,
        }
    }

    pub fn description(&self) -> String {
        let r = self.reading();
        let correction = self
            .correction_of
            .as_ref()
            .map(|id| format!("更正原条目 {id}。"))
            .unwrap_or_default();
        let verification = if self.checks == 0 {
            "检查结果未知。"
        } else {
            ""
        };
        format!(
            "{correction}{}{verification}{} 下一步，{} 依据为{}。",
            r.summary, r.impact, r.next_action, r.evidence_summary
        )
    }

    fn priority(&self) -> (bool, bool, Reverse<u8>, Reverse<Time>, &str) {
        let weight = match self.risk {
            RiskLevel::P0 => 6,
            RiskLevel::P1 => 5,
            _ if self.verification == Verification::Failed => 4,
            RiskLevel::P2 => 3,
            RiskLevel::Info
                if matches!(
                    self.observation,
                    Some(
                        Observation::Display
                            | Observation::Visibility
                            | Observation::ReadingFilter
                            | Observation::Action
                            | Observation::Toggle
                            | Observation::Rename
                    )
                ) =>
            {
                2
            }
            RiskLevel::Info => 1,
        };
        (
            self.learning,
            !self.pending(),
            Reverse(weight),
            Reverse(self.updated_at),
            &self.brief_id,
        )
    }
}

pub(super) fn today(items: &[BriefItem], now: Time, zone: Option<Tz>) -> Vec<&BriefItem> {
    let date = day(now, zone);
    items
        .iter()
        .filter(|i| day(i.updated_at, zone) == date)
        .collect()
}

fn verification(checks: &[TestStatus]) -> Verification {
    if checks.contains(&TestStatus::Failed) {
        Verification::Failed
    } else if !checks.is_empty() && checks.iter().all(|status| *status == TestStatus::Passed) {
        Verification::Passed
    } else {
        Verification::Unknown
    }
}

#[derive(Default)]
struct Evidence {
    observation: Option<Observation>,
    signals: BTreeSet<RiskSignal>,
    files: BTreeSet<String>,
    events: BTreeSet<String>,
    insights: BTreeSet<String>,
    risk: Option<RiskLevel>,
}

fn gather(unit: &WorkUnit, insights: &[Insight]) -> BTreeMap<Topic, Evidence> {
    let mut topics = BTreeMap::<Topic, Evidence>::new();
    let changes = &unit.change_set;
    let valid_files = changes.scope != ChangeScope::Unavailable && !changes.formatting_only;
    if let Some(review) = &changes.review {
        // A local comparison already filtered repeated findings. Rebuilding
        // from the entire dirty tree here would re-publish yesterday's work.
        if valid_files && changes.scope == ChangeScope::WorktreeAtTurnEnd {
            let known: BTreeSet<_> = changes.files.iter().map(|f| &f.path).collect();
            for item in &review.page.items {
                let Some(primary) = item.sources.first() else {
                    continue;
                };
                if !item.sources.iter().all(|s| known.contains(&s.path)) {
                    continue;
                }
                let Some(topic) = Topic::file(&primary.path) else {
                    continue;
                };
                let group = topics.entry(topic).or_default();
                group.observation.get_or_insert(item.kind);
                group
                    .files
                    .extend(item.sources.iter().map(|s| s.path.clone()));
            }
        }
    } else if valid_files {
        for file in &changes.files {
            if let Some(topic) = Topic::file(&file.path) {
                topics
                    .entry(topic)
                    .or_default()
                    .files
                    .insert(file.path.clone());
            }
        }
    }
    for i in insights
        .iter()
        .filter(|i| i.work_unit_id == unit.id && source(&i.id, "ins_"))
    {
        for e in &i.evidence {
            let topic = match (i.kind, e.kind) {
                (InsightType::Risk, EvidenceKind::Event)
                    if !e.reference.is_empty() && unit.events.contains(&e.reference) =>
                {
                    let risk = topics.entry(Topic::Risk).or_default();
                    risk.events.insert(e.reference.clone());
                    risk.signals.extend(&i.risk_signals);
                    Topic::Risk
                }
                (
                    InsightType::Explain | InsightType::Decision | InsightType::TestGap,
                    EvidenceKind::File,
                ) => {
                    let Some(topic) = Topic::file(&e.reference) else {
                        continue;
                    };
                    if !topics
                        .get(&topic)
                        .is_some_and(|t| t.files.contains(&e.reference))
                    {
                        continue;
                    }
                    topic
                }
                _ => continue,
            };
            let group = topics.entry(topic).or_default();
            group.insights.insert(i.id.clone());
            if i.kind != InsightType::Explain {
                group.risk = Some(i.risk_level);
            }
        }
    }
    topics
}

fn drafts(unit: &WorkUnit, insights: &[Insight], zone: Option<Tz>) -> Vec<BriefItem> {
    let Some(time) = Time::from_timestamp(unit.end_at, 0)
        .filter(|t| (0..=253402214399).contains(&t.timestamp()))
    else {
        return vec![];
    };
    let mut groups = gather(unit, insights);
    // One check record can describe a whole turn. Don't attribute it to
    // multiple modules, or assume it covered all files in the snapshot.
    let checks: BTreeMap<_, _> = unit
        .tests
        .iter()
        .filter(|t| !t.evidence.is_empty() && unit.events.contains(&t.evidence))
        .map(|t| (t.evidence.clone(), t.status))
        .collect();
    let mut candidates = groups
        .keys()
        .filter(|t| !matches!(t, Topic::Risk | Topic::Documentation | Topic::Configuration))
        .copied();
    let checked = match (candidates.next(), candidates.next()) {
        (Some(only), None) => only,
        _ => Topic::Checks,
    };
    if !checks.is_empty() {
        let group = groups.entry(checked).or_default();
        group.events.extend(checks.keys().cloned());
        for i in insights.iter().filter(|i| {
            i.work_unit_id == unit.id && i.kind == InsightType::TestGap && source(&i.id, "ins_")
        }) {
            if i.evidence
                .iter()
                .any(|e| e.kind == EvidenceKind::Test && checks.contains_key(&e.reference))
            {
                group.insights.insert(i.id.clone());
                group.risk = Some(i.risk_level);
            }
        }
    }
    groups
        .into_iter()
        .map(|(category, evidence)| {
            let statuses = if category == checked {
                checks.values().copied().collect::<Vec<_>>()
            } else {
                vec![]
            };
            // Unit identity includes the emitter family and boundary. A repeated
            // filename, similar conclusion or nearby timestamp is never a join key.
            let seed =
                serde_json::to_vec(&(&unit.project_id, &unit.session_id, &unit.id, category))
                    .unwrap();
            let brief_id = format!("brief-{}", &blake3::hash(&seed).to_hex()[..24]);
            let file_stats = unit
                .change_set
                .files
                .iter()
                .filter(|f| evidence.files.contains(&f.path))
                .map(|f| (&f.path, (f.additions, f.deletions, f.hunks)))
                .collect::<BTreeMap<_, _>>();
            let hash = blake3::hash(
                &serde_json::to_vec(&(&file_stats, &evidence.events, &statuses)).unwrap(),
            );
            let (additions, deletions, unmeasured) =
                file_stats
                    .values()
                    .fold((0u64, 0u64, 0usize), |(a, d, u), &(plus, minus, _)| {
                        (
                            a.saturating_add(plus),
                            d.saturating_add(minus),
                            u + usize::from(plus == 0 && minus == 0),
                        )
                    });
            let focus = evidence.files.iter().filter_map(|f| Focus::of(f)).collect();
            let source_refs = std::iter::once(unit.id.clone())
                .chain(evidence.insights)
                .collect();
            BriefItem {
                brief_id,
                revision: 1,
                project_id: unit.project_id.clone(),
                category,
                observation: evidence.observation,
                published_at: time,
                updated_at: time,
                archive_day: day(time, zone),
                learning: unit.mode == WorkUnitMode::Learning,
                risk: evidence.risk.unwrap_or_default(),
                signals: evidence.signals,
                scope: if evidence.files.is_empty() {
                    ChangeScope::Unavailable
                } else {
                    unit.change_set.scope
                },
                files: evidence.files.len(),
                additions,
                deletions,
                unmeasured,
                focus,
                checks: statuses.len(),
                verification: verification(&statuses),
                source_refs,
                evidence_hash: hash.to_hex().to_string(),
                correction_of: None,
            }
        })
        .collect()
}

/// Rebuild only verifiable items in the current cognition window. Previous
/// versions supply identity metadata, never output text or evidence.
pub(super) fn rebuild(
    snapshot: &CognitionSnapshot,
    old: &[BriefItem],
    zone: Option<Tz>,
) -> Vec<BriefItem> {
    let project_id = format!("proj_{}", snapshot.project_key);
    let saved = Time::from_timestamp_millis(snapshot.saved_at);
    let previous: BTreeMap<_, _> = old.iter().map(|i| (i.brief_id.as_str(), i)).collect();
    let mut result = BTreeMap::new();
    for unit in &snapshot.work_units {
        if unit.project_id != project_id || !source(&unit.id, "wu_") || unit.session_id.is_empty() {
            continue;
        }
        for mut item in drafts(unit, &snapshot.insights, zone) {
            if let Some(prior) = previous.get(item.brief_id.as_str()) {
                item.revision = prior.revision;
                item.published_at = prior.published_at;
                item.archive_day = prior.archive_day;
                item.updated_at = prior.updated_at;
                let mut correction = old
                    .iter()
                    .find(|i| i.correction_of.as_ref() == Some(&item.brief_id));
                if &item != *prior {
                    item.revision = item.revision.saturating_add(1);
                    item.updated_at = saved.unwrap_or(item.updated_at).max(item.updated_at);
                    if item.verification != prior.verification
                        && (prior.verification != Verification::Unknown
                            || item.verification == Verification::Failed)
                    {
                        let mut notice = item.clone();
                        notice.correction_of = Some(item.brief_id.clone());
                        notice.brief_id = format!("{}-c{}", item.brief_id, item.revision);
                        notice.revision = 1;
                        notice.published_at = item.updated_at;
                        notice.archive_day = day(item.updated_at, zone);
                        result.insert(notice.brief_id.clone(), notice);
                        correction = None;
                    }
                }
                if let Some(last) = correction {
                    let mut notice = item.clone();
                    notice.correction_of = Some(item.brief_id.clone());
                    notice.brief_id = last.brief_id.clone();
                    notice.published_at = last.published_at;
                    notice.archive_day = last.archive_day;
                    notice.revision = last.revision + u32::from(&item != *prior);
                    result.insert(notice.brief_id.clone(), notice);
                }
            }
            result.insert(item.brief_id.clone(), item);
        }
    }
    let mut items: Vec<_> = result.into_values().collect();
    items.sort_by(|a, b| a.priority().cmp(&b.priority()));
    items
}
