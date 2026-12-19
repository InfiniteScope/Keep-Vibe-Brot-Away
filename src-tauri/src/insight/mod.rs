//! Evidence-backed Insight domain model and deterministic Phase 1 analyzer.

use crate::prelude::*;

use crate::workunit::is_generic_boundary_intent;

pub const INSIGHT_KEEP: usize = 300;

catalog!(#[derive(Default)] #[serde(rename_all = "kebab-case")] pub enum InsightType, as_str -> &'static str {
    Risk => "risk", Decision => "decision", TestGap => "test-gap", #[default] Explain => "explain", Question => "question",
});

guides!(pub enum RiskSignal {
    ExternalApi => "外部 API", "外部请求超时后，重试可能重复提交同一操作。", "检查超时和重试逻辑，确认同一操作只会生效一次。";
    ErrorPath => "异常路径", "如果中途失败，界面可能仍显示成功，或留下未完成的写入。", "模拟一次失败，核对提示和实际保存的数据是否一致。";
    Todo => "TODO/FIXME", "标记可能已经过时。", "对照改动确认是否仍有工作未完成。";
});

catalog!(#[derive(Default)] pub enum RiskLevel, card_severity -> &'static str {
    #[default] #[serde(rename = "info")] Info => "info", P2 => "P1", P1 => "P1", P0 => "P0",
});

records! { derive(Debug, PartialEq)
    #[derive(Copy, Eq)] pub enum EvidenceKind { File, Line, Diff, Test, Event }

    pub struct Evidence { pub kind: EvidenceKind, #[serde(rename = "ref")] pub reference: String, pub excerpt: String }
}

records! { projection #[derive(Debug, PartialEq)] pub struct Insight
    from WorkUnit::finding(&self, kind: InsightType, confidence: f32, evidence: Vec<Evidence>,
                           title: impl AsRef<str>, impact: impl Into<String>, action: impl Into<String>) {
        debug_assert!(!evidence.is_empty());
        let refs = evidence.iter().map(|e| e.reference.as_str()).join("|");
        let seed = format!("{}|{}|{refs}", self.id, kind.as_str());
    } {
        pub id: String = format!("ins_{}", short_id(seed, 16)), pub work_unit_id: String = self.id.clone(),
        #[serde(rename = "type")] pub kind: InsightType,
        pub conclusion: String = truncate_chars(title.as_ref(), 240), pub evidence: Vec<Evidence>,
        pub importance: String = impact.into(), pub suggested_action: String = action.into(),
        pub risk_level: RiskLevel = if kind == InsightType::Explain { RiskLevel::Info } else { RiskLevel::P2 },
        /// Older snapshots have no typed observations.
        #[serde(default, skip_serializing_if = "Vec::is_empty")] pub risk_signals: Vec<RiskSignal> = vec![],
        pub confidence: f32 = confidence.clamp(0.0, 1.0),
    }
}

impl Evidence {
    queries! { new(kind: EvidenceKind, reference: &str, excerpt: impl Into<String>) -> Self =
    Self { kind, reference: reference.into(), excerpt: excerpt.into() }; }

    fn event(e: &NormalizedEvent, limit: usize) -> Self {
        let x = &e.excerpt;
        Self::new(EvidenceKind::Event, &e.id, truncate_chars(if x.intent.is_empty() { &x.diff_head } else { &x.intent }, limit))
    }
}

// A card needs at least one supporting record. Build the copy only for supported findings.
macro_rules! assess {
    ($unit:expr, $kind:ident, $confidence:expr, $evidence:expr; $title:expr, $why:expr, $action:expr) => {{
        let evidence: Vec<Evidence> = $evidence;
        (!evidence.is_empty()).then(|| $unit.finding(InsightType::$kind, $confidence, evidence, $title, $why, $action))
    }};
}

impl WorkUnit {
    fn files<'a>(&'a self, select: impl Fn(&str) -> bool + 'a) -> impl Iterator<Item = &'a FileChange> {
        self.change_set.files.iter().filter(move |f| select(&f.path))
    }

    fn evidence<'a>(&self, files: impl Iterator<Item = &'a FileChange>, limit: usize) -> Vec<Evidence> {
        let scope = self.change_set.scope.description();
        let describe = |f: &FileChange| {
            let (a, d) = (f.additions, f.deletions);
            let change = if a == 0 && d == 0 { "变更行数未采集".into() } else { format!("+{a}/-{d}") };
            Evidence::new(EvidenceKind::File, &f.path, format!("{scope}：{change}"))
        };
        files.take(limit).map(describe).collect()
    }

    fn local_review(&self) -> Option<Insight> {
        let first = self.change_set.review.as_ref()?.page.items.first()?;
        let refs = first.sources.iter().map(|s| Evidence::new(EvidenceKind::File, &s.path, &s.detail));
        if let Some(focus) = first.focus() {
            return assess!(self, Explain, 0.9, refs.collect(); &focus.question, &focus.risk, &focus.check);
        }
        assess!(self, Explain, 0.9, refs.collect(); &first.title, &first.impact, &first.check)
    }

    fn summary(&self, events: &[NormalizedEvent]) -> Option<Insight> {
        let files = &self.change_set.files;
        if files.is_empty() {
            let event = events.iter().rev().find(|e| {
                let text = e.excerpt.intent.trim();
                (e.emitter == "codex-notify" || e.event_type == "message.updated") && !text.is_empty() && !is_generic_boundary_intent(text)
            })?;
            return assess!(self, Explain, 0.45, vec![Evidence::event(event,220)];
                "本回合已结束，当前 Git 工作区没有可定位的变更。",
                "仅有 Agent 的事件摘要，还无法核实具体改动。", "如果本轮已有提交，请对照最近的提交记录。");
        }
        let (subject, confidence) = match self.change_set.scope {
            ChangeScope::WorktreeAtTurnEnd => ("回合结束时 Git 工作区可见", 0.72),
            ChangeScope::PartialWorktreeAtTurnEnd => ("Git 证据未完整采集，当前拿到", 0.5),
            ChangeScope::AgentEvents => ("Agent 写事件声明本回合涉及", 0.55),
            ChangeScope::Unavailable => ("当前拿到未分级证据对应", 0.35),
        };
        let (a, d, missing) = crate::workunit::line_totals(files.iter().map(|f| (f.additions, f.deletions)));
        let lines = if missing == 0 { format!("+{a}/-{d}") } else { format!("已统计 +{a}/-{d}，{missing} 个文件行数未计") };
        let (names, more) = (files.iter().take(3).map(|f| f.path.as_str()).join("、"), if files.len() > 3 { " 等" } else { "" });
        assess!(self, Explain, confidence, self.evidence(files.iter(), 8);
            format!("{subject} {} 个文件（{lines}）：{names}{more}", files.len()),
            format!("依据为{}，无法判断全部改动是否来自本回合。", self.change_set.scope.description()),
            "先核对文件范围，再查看风险与测试缺口。")
    }

    fn test_gap(&self) -> Option<Insight> {
        let source = |path: &str| is_source_file(path) && !is_test_file(path);
        let count = self.files(source).count();
        return_if!(count == 0, None);
        let tests = crate::workunit::latest_checks(self.tests.iter())
            .filter(|t| check(&t.name).is_none_or(|(_, kind)| kind == Check::Test))
            .collect_vec();
        if tests.is_empty() {
            return assess!(self, TestGap, 0.9, self.evidence(self.files(source), 5);
                format!("检测到 {count} 个源文件变更，本轮未捕获测试命令。"), "目前无法判断是否运行过测试。",
                "运行相关测试，并让适配器记录退出状态。");
        }
        let failed = tests.iter().filter(|t| t.status == TestStatus::Failed).collect_vec();
        if !failed.is_empty() {
            let evidence = failed.iter().take(5).map(|t| Evidence::new(EvidenceKind::Test, &t.evidence, &t.name)).collect();
            return assess!(self, TestGap, 0.9, evidence;
                format!("捕获到 {} 条以非零退出码结束的测试命令。", failed.len()),
                "已核实的失败需要复查，单次失败不能判断风险等级。",
                "核对失败输出，修复后重新运行对应测试。");
        }
        let unknown = tests.into_iter().filter(|t| t.status == TestStatus::Unknown).take(5);
        assess!(self, TestGap, 0.98, unknown.map(|t| Evidence::new(EvidenceKind::Test, &t.evidence, &t.name)).collect();
            "已记录测试命令，缺少可核实的执行结果。", "只知道工具已返回，还不能判断测试是否通过。",
            "核对测试报告，或用单条命令重跑并记录退出状态。")
    }

    fn decision(&self) -> Option<Insight> {
        let evidence = self.evidence(self.files(is_decision_file), 5);
        let title = format!("{} 等配置文件有改动，具体配置项尚未核对。", evidence.first()?.reference);
        assess!(self, Decision, 0.82, evidence; title, "构建环境可能需要同步修改。仅凭文件名无法判断具体影响。",
            "查看下方清单文件的差异，对照构建记录检查依赖能否正常安装。")
    }

    fn event_risk(&self, events: &[NormalizedEvent]) -> Option<Insight> {
        use RiskSignal::*;
        let mut signals = BTreeSet::new();
        let flagged = events.iter().filter(|e| {
            let x = &e.excerpt;
            x.has_api_call || x.has_error_path || x.todo_or_fixme
        });
        for e in flagged.clone() {
            let x = &e.excerpt;
            signals.extend(x.has_api_call.then_some(ExternalApi));
            signals.extend(x.has_error_path.then_some(ErrorPath));
            signals.extend(x.todo_or_fixme.then_some(Todo));
        }
        return_if!(signals.is_empty(), None);
        let refs = flagged.clone().take(5).map(|e| Evidence::event(e, 180));
        let files = flagged.flat_map(|e| &e.excerpt.files).filter(|p| !p.trim().is_empty()).unique().take(5);
        let attached = files.map(|p| Evidence::new(EvidenceKind::File, p, "风险事件关联文件"));
        let names = signals.iter().map(|s| s.guide().0).join("、");
        let mut risk = assess!(self, Risk, 0.68, refs.chain(attached).collect();
            format!("Agent 事件包含 {names} 信号，需要核对对应实现。"),
            "这些标记来自适配器文本，尚未确认存在缺陷。", "定位证据事件对应的文件，检查失败路径与遗留标记。")?;
        risk.risk_signals = signals.into_iter().collect();
        Some(risk)
    }
}

pub fn analyze(unit: &WorkUnit, events: &[NormalizedEvent]) -> Vec<Insight> {
    return_if!(events.last().is_some_and(|e| e.emitter == crate::codex::EMITTER), unit.local_review().into_iter().collect());
    [unit.summary(events), unit.test_gap(), unit.event_risk(events), unit.decision()].into_iter().flatten().collect()
}

pub fn primary(insights: &[Insight]) -> Option<&Insight> {
    // Severity first. At equal severity, the first declared kind has precedence.
    insights.iter().max_by(|a, b| {
        a.risk_level
            .cmp(&b.risk_level)
            .then_with(|| b.kind.cmp(&a.kind))
            .then_with(|| a.confidence.partial_cmp(&b.confidence).unwrap_or(std::cmp::Ordering::Equal))
    })
}

pub(crate) fn is_source_file(path: &str) -> bool {
    const SOURCES: &str = "rs ts tsx js jsx vue py go java kt swift cs cpp c h";
    path.rsplit_once('.').is_some_and(|(_, ext)| SOURCES.split_ascii_whitespace().any(|s| ext.eq_ignore_ascii_case(s)))
}

pub(crate) fn is_test_file(path: &str) -> bool {
    let lower = path.to_ascii_lowercase().replace('\\', "/");
    lower.split('/').any(|dir| matches!(dir, "test" | "tests")) || contains_any(&lower, &["__tests__", ".test.", ".spec."])
}

pub(crate) fn is_decision_file(path: &str) -> bool {
    const MANIFESTS: &str = "cargo.toml cargo.lock package.json package-lock.json pnpm-lock.yaml yarn.lock \
        pyproject.toml requirements.txt go.mod dockerfile tauri.conf.json";
    let rooted = format!("/{}", path.to_ascii_lowercase().replace('\\', "/"));
    let file = rooted.rsplit('/').next().unwrap();
    MANIFESTS.split_ascii_whitespace().contains(&file) || contains_any(&rooted, &["/.github/workflows/", "/migrations/"])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::{Excerpt, NormalizedEvent, SCHEMA};
    use crate::workunit::{ChangeSet, TestResult, WorkUnitMode};

    fn unit(files: &[&str], tests: bool) -> WorkUnit {
        WorkUnit {
            id: "wu_test".into(),
            project_id: "proj_test".into(),
            session_id: "session".into(),
            agent: String::new(),
            goal: "change parser".into(),
            mode: WorkUnitMode::Control,
            start_at: 1,
            active_since: None,
            end_at: 2,
            events: vec!["event-1".into()],
            change_set: ChangeSet {
                files: files.iter().map(|path| FileChange { path: path.to_string(), additions: 3, deletions: 1, hunks: 0 }).collect(),
                scope: ChangeScope::WorktreeAtTurnEnd,
                ..Default::default()
            },
            executions: vec![],
            tests: if tests {
                vec![TestResult { name: "cargo test".into(), status: TestStatus::Unknown, evidence: "event-test".into() }]
            } else {
                vec![]
            },
        }
    }

    fn source_event() -> NormalizedEvent {
        NormalizedEvent {
            schema: SCHEMA.into(),
            id: "event-1".into(),
            emitter: "test".into(),
            event_type: "tool.completed".into(),
            tool_name: "edit".into(),
            ts: 1,
            project_path: "C:/repo".into(),
            session_id: "session".into(),
            excerpt: Excerpt::default(),
            execution: None,
        }
    }

    #[test]
    fn every_generated_insight_has_local_evidence() {
        let insights = analyze(&unit(&["src/lib.rs", "Cargo.toml"], false), &[source_event()]);
        assert!(insights.len() >= 3);
        assert!(insights.iter().all(|insight| !insight.evidence.is_empty()));
        assert!(insights.iter().flat_map(|insight| insight.evidence.iter()).all(|evidence| !evidence.reference.is_empty()));
    }

    #[test]
    fn missing_test_event_becomes_scoped_test_gap() {
        let insights = analyze(&unit(&["src/lib.rs"], false), &[source_event()]);
        let gap = insights.iter().find(|insight| insight.kind == InsightType::TestGap).unwrap();
        assert!(gap.conclusion.contains("未捕获测试命令"));
        assert_eq!(gap.risk_level, RiskLevel::P2);
    }

    #[test]
    fn successful_build_does_not_imply_running_tests() {
        let mut u = unit(&["src/app.ts"], true);
        u.tests[0].status = TestStatus::Passed;
        for cmd in ["npm run build", "cargo test --no-run", "go test -c"] {
            u.tests[0].name = cmd.into();
            assert!(u.test_gap().unwrap().conclusion.contains("未捕获测试命令"), "{cmd}");
        }
        for path in ["tests/a.rs", "test\\login.js", "src/__tests__/main.ts"] {
            assert!(unit(&[path], false).test_gap().is_none(), "{path}");
        }
        assert!(is_decision_file(".github/workflows/ci.yml"));
        assert!(!is_decision_file("plain.notgithub/workflows/ci.yml"));
    }

    #[test]
    fn failed_test_is_p2_with_execution_evidence() {
        let mut work_unit = unit(&["src/lib.rs"], true);
        work_unit.tests[0].status = TestStatus::Failed;
        let insights = analyze(&work_unit, &[source_event()]);
        let gap = insights.iter().find(|insight| insight.kind == InsightType::TestGap).expect("failed test should produce a test-gap insight");
        assert_eq!(gap.risk_level, RiskLevel::P2);
        assert_eq!(gap.evidence[0].reference, "event-test");
        assert!(gap.conclusion.contains("非零退出码"));
    }

    #[test]
    fn manifest_change_becomes_confirmation_candidate() {
        let insights = analyze(&unit(&["package.json"], false), &[source_event()]);
        assert!(insights.iter().any(|insight| insight.kind == InsightType::Decision));
    }

    #[test]
    fn risk_keeps_file_evidence_for_stale_detection() {
        let mut event = source_event();
        event.excerpt.has_error_path = true;
        event.excerpt.files = vec!["src/lib.rs".into(), "src/lib.rs".into()];

        let risk =
            analyze(&unit(&[], false), &[event]).into_iter().find(|insight| insight.kind == InsightType::Risk).expect("风险信号应生成 Insight");
        let file_evidence = risk.evidence.iter().filter(|item| item.kind == EvidenceKind::File).collect::<Vec<_>>();
        assert_eq!(file_evidence.len(), 1, "重复文件引用应去重");
        assert_eq!(file_evidence[0].reference, "src/lib.rs");
    }

    #[test]
    fn insight_contract_round_trips() {
        let insight = analyze(&unit(&["src/lib.rs"], true), &[source_event()]).into_iter().next().unwrap();
        let json = serde_json::to_string(&insight).unwrap();
        let decoded: Insight = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, insight);
        assert!(json.contains("\"type\":\"explain\""));
        assert!(json.contains("\"ref\":"));
    }

    #[test]
    fn primary_prefers_actionable_insight_over_explanation() {
        let insights = analyze(&unit(&["src/lib.rs", "Cargo.toml"], false), &[source_event()]);
        assert_eq!(primary(&insights).unwrap().kind, InsightType::Decision);
    }

    #[test]
    fn primary_never_hides_p1_behind_p2_risk() {
        let work_unit = unit(&["src/lib.rs"], false);
        let mut insights = analyze(&work_unit, &[source_event()]);
        let test_gap = insights.iter_mut().find(|insight| insight.kind == InsightType::TestGap).unwrap();
        test_gap.risk_level = RiskLevel::P1;
        insights.push(work_unit.finding(
            InsightType::Risk,
            0.99,
            vec![Evidence::new(EvidenceKind::Event, "event-risk", "启发式信号")],
            "文本启发式风险",
            "仅是线索",
            "人工核对",
        ));

        assert_eq!(primary(&insights).unwrap().kind, InsightType::TestGap);
    }
}
