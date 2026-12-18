//! WorkUnit domain model and turn-boundary aggregation.
//!
//! The normalized event log remains the ingestion protocol. This module raises
//! those low-level events into one complete Agent turn.

pub mod git;
pub(crate) mod layout;
pub mod review;

use crate::prelude::*;

pub const MAX_WORKUNIT_EVENTS: usize = 200;
pub const WORKUNIT_KEEP: usize = 100;
pub(crate) const QUIET: i64 = 15 * 60;

catalog!(#[derive(Default)] #[serde(rename_all = "camelCase")] pub enum ChangeScope, description -> &'static str {
    WorktreeAtTurnEnd => "回合结束时工作区相对 HEAD 的快照",
    PartialWorktreeAtTurnEnd => "未完整采集的工作区快照",
    AgentEvents => "Agent 事件声明的相关文件",
    #[default] Unavailable => "无可用变更证据",
});

records! { derive(Debug, PartialEq, Eq, Default)
    #[derive(Copy)] pub enum WorkUnitMode { #[default] Control, Learning }
    #[derive(Copy)] pub enum TestStatus { Passed, Failed, Skipped, #[default] Unknown }

    #[serde(default)] pub struct FileChange { pub path: String, pub additions: u64, pub deletions: u64, pub hunks: u64 }

    #[serde(default)] pub struct ChangeSet {
        pub base_ref: Option<String>, pub head_ref: Option<String>, pub files: Vec<FileChange>,
        pub scope: ChangeScope,
        /// A conservative presentation hint, never a verification result.
        pub formatting_only: bool,
        /// Local display and comparison data. Never copy free text to outgoing feeds.
        #[serde(skip_serializing_if = "Option::is_none")] pub review: Option<review::Review>,
        #[serde(skip_serializing_if = "Option::is_none")] pub collection_error: Option<String>,
    }

    #[serde(default)] pub struct TestResult { pub name: String, pub status: TestStatus, pub evidence: String }
}

/// 一次命令执行的独立记录，按执行 ID 去重（不是按命令文本）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ExecutionRecord {
    pub id: String,
    pub command: String,
    pub cwd: String,
    pub started_at: i64,
    pub ended_at: i64,
    pub exit_code: Option<i32>,
    pub result_source: String,
    pub output_ref: String,
    pub output_excerpt: String,
    pub event_id: String,
}

records! { projection #[derive(Debug, PartialEq, Eq)] pub struct WorkUnit
    from NormalizedEvent::close_turn(&self, source: &[NormalizedEvent], since: i64) {
        let project_id = format!("proj_{}", project_key(&self.project_path));
        let (agent, session_id) = (self.emitter.clone(), self.session());
        let (seed, start_at) = (format!("{project_id}|{}|{session_id}|{}", agent_family(&agent), self.id), source[0].ts);
    } {
        pub id: String = format!("wu_{}", short_id(seed, 16)), pub project_id: String, pub session_id: String,
        #[serde(default, skip_serializing_if = "String::is_empty")] pub agent: String,
        pub goal: String = infer_goal(source), pub mode: WorkUnitMode = WorkUnitMode::Control,
        pub start_at: i64, pub end_at: i64 = self.ts, pub events: Vec<String> = source.iter().map(|e| e.id.clone()).collect(),
        #[serde(default, skip_serializing_if = "Option::is_none")] pub active_since: Option<i64> = (since != start_at).then_some(since),
        pub change_set: ChangeSet = ChangeSet::default(), pub tests: Vec<TestResult> = extract_tests(source),
        #[serde(default)] pub executions: Vec<ExecutionRecord> = extract_executions(source),
    }
}

pub(crate) fn line_totals(changes: impl Iterator<Item = (u64, u64)>) -> (u64, u64, usize) {
    changes
        .fold((0, 0, 0), |(a, d, u), (plus, minus)| (a.saturating_add(plus), d.saturating_add(minus), u + usize::from(plus == 0 && minus == 0)))
}

queries! { in ChangeSet;
    /// Analysis and phone updates require a complete end-of-turn snapshot.
    pub(crate) complete_review(&self) -> Option<&review::Review> =
        self.review.as_ref().filter(|_| self.scope == ChangeScope::WorktreeAtTurnEnd && self.collection_error.is_none());
}

queries! { in WorkUnit;
    pub(crate) activity_key(&self) -> String = crate::events::session_key(&self.agent, &self.session_id);
    pub(crate) checks(&self) -> impl Iterator<Item = &TestResult> =
        latest_checks(self.tests.iter().filter(|t| !t.evidence.is_empty() && self.events.contains(&t.evidence)));
}

records! { local pub struct CompletedWorkUnit {
    pub work_unit: WorkUnit, pub project_path: String, pub boundary_event_id: String, pub source_events: Vec<NormalizedEvent>,
} }

queries! {
    pub is_completion_boundary(event: &NormalizedEvent) -> bool = event.event_type == "session.ended"
        || (event.event_type == "turn.ended" && event.excerpt.intent.trim() != "子代理回合结束");
    // Anonymous turns cannot cross emitters. Identified turns may cross compatible adapters.
    same_session(event: &NormalizedEvent, boundary: &NormalizedEvent) -> bool =
        event.session_id == boundary.session_id && (event.emitter == boundary.emitter
            || !event.session_id.is_empty() && agent_family(&event.emitter) == agent_family(&boundary.emitter));
}

/// Close one WorkUnit at a turn/session boundary.
///
/// Ingestion order defines turn boundaries. Adapters must preserve delivery
/// order: guessing from second-level timestamps would let one event leak into
/// two adjacent WorkUnits.
pub fn aggregate_at_boundary(events: &VecDeque<NormalizedEvent>, boundary_event_id: &str) -> Option<CompletedWorkUnit> {
    let index = events.iter().rposition(|e| e.id == boundary_event_id)?;
    let boundary = &events[index];
    return_if!(!is_completion_boundary(boundary), None);
    // Walk only this session, copying at most one bounded turn in arrival order.
    let same = events.range(..index).rev().filter(|e| same_session(e, boundary)).take(MAX_WORKUNIT_EVENTS - 1);
    // An abandoned turn can extend a round, without contributing any of its evidence.
    // Conversely, a long-running turn can cross an entire quiet window.
    let (mut since, mut prior) = (boundary.active_since(), same.clone().take_while(|e| !is_completion_boundary(e)));
    while let Some(e) = prior.next().filter(|e| since.saturating_sub(e.ts) < QUIET) {
        since = since.min(e.active_since());
    }
    let active = same.take_while(|e| !is_completion_boundary(e) && e.event_type != "turn.aborted");
    let mut source_events =
        std::iter::once(boundary).chain(active.take_while_inclusive(|e| e.event_type != "turn.started")).cloned().collect_vec();
    return_if!(boundary.event_type == "session.ended" && source_events.len() == 1, None);
    source_events.reverse();
    let work_unit = boundary.close_turn(&source_events, since);
    let (project_path, boundary_event_id) = (boundary.project_path.clone(), boundary.id.clone());
    Some(CompletedWorkUnit { work_unit, project_path, boundary_event_id, source_events })
}

fn infer_goal(events: &[NormalizedEvent]) -> String {
    let mut intents = events.iter().map(|e| (e.event_type.as_str(), e.excerpt.intent.trim())).filter(|(_, i)| !i.is_empty());
    let chosen = intents.clone().find(|(t, _)| *t == "message.updated").or_else(|| intents.find(|(_, i)| !is_generic_boundary_intent(i)));
    chosen.map(|(_, i)| truncate_chars(i, MAX_INTENT_CHARS)).unwrap_or_default()
}

queries! { pub(crate) is_generic_boundary_intent(intent: &str) -> bool =
matches!(intent, "回合结束" | "回合结束(停止钩子应答)" | "本轮处理结束" | "Codex 回合结束") || intent.starts_with("会话结束("); }

// Only fixed labels and advice may leave the desktop. Arguments stay local.
catalog!(pub(crate) enum Check, advice -> &'static str {
    Test => "先定位第一处报错，区分用例失败和测试未能启动。修复后重跑原命令。",
    CompileTests => "查看编译日志中最早失败的步骤。修复后先重新编译，再运行用例。",
    Build => "先看构建日志中最早失败的步骤。修复后按相同参数重新构建。",
    Types => "先查看第一处类型错误，对照调用方传入的值和声明。修复后重跑类型检查。",
    Lint => "先核对第一条未通过的规则和对应代码。修改后重跑代码检查。",
});

macro_rules! tests {
    ($($label:literal => $($cmd:literal)|+),+ $(,)?) => {
        const TESTS: &[(&str, &str)] = &[$($(($cmd, $label),)+)+];
    };
}
tests! {
    "Rust" => "cargo test", "Node.js" => "node --test", "Python" => "python -m unittest",
    "npm" => "npm test" | "npm run test", "pnpm" => "pnpm test" | "pnpm run test",
    "Yarn" => "yarn test" | "yarn run test", "pytest" => "pytest" | "python -m pytest",
    "Go" => "go test", ".NET" => "dotnet test", "Maven" => "mvn test",
    "Gradle" => "gradle test" | "./gradlew test" | "gradlew.bat test" | r".\gradlew.bat test",
}

pub(crate) fn check(name: &str) -> Option<(&'static str, Check)> {
    use Check::*;
    let cmd = name.strip_prefix("$ ").unwrap_or(name).trim();
    let mut words = cmd.split_ascii_whitespace();
    let starts = |s: &str| cmd.strip_prefix(s).is_some_and(|t| t.is_empty() || t.starts_with([' ', '\t']));
    if let Some((_, label)) = TESTS.iter().find(|(s, _)| starts(s)) {
        return Some(match *label {
            "Rust" if words.by_ref().take_while(|a| *a != "--").contains(&"--no-run") => ("Rust 测试编译", CompileTests),
            "Go" if words.contains(&"-c") => ("Go 测试编译", CompileTests),
            _ => (*label, Test),
        });
    }
    let (tool, arg) = (words.next()?, words.next()?);
    Some(match (tool, arg) {
        ("cargo", "check") => ("Rust 编译检查", Build),
        ("cargo", "build") => ("Rust 构建", Build),
        ("cargo", "clippy") => ("Clippy", Lint),
        ("go", "build") => ("Go 构建", Build),
        ("dotnet", "build") => (".NET 构建", Build),
        ("tsc", "--noEmit") => ("类型检查", Types),
        ("npm" | "pnpm" | "yarn", _) if arg == "run" || tool != "npm" => match if arg == "run" { words.next()? } else { arg } {
            "build" => ("项目构建", Build),
            "typecheck" | "type-check" => ("类型检查", Types),
            "lint" => ("代码检查", Lint),
            _ => return None,
        },
        _ => return None,
    })
}

// Keep every execution in the ledger, but only the last attributable check
// per command should affect pending failures and the final verdict.
pub(crate) fn latest_checks<'a>(tests: impl Iterator<Item = &'a TestResult>) -> impl Iterator<Item = &'a TestResult> {
    let mut latest = BTreeMap::new();
    for test in tests {
        if test.status != TestStatus::Unknown || !latest.contains_key(&test.name) {
            latest.insert(&test.name, test);
        }
    }
    latest.into_values()
}

/// 每条执行记录都保留，只按执行 ID 去重；重传同一执行不会变成两次运行。
fn extract_executions(events: &[NormalizedEvent]) -> Vec<ExecutionRecord> {
    let mut seen = HashSet::new();
    let mut records = Vec::new();
    for event in events {
        let Some(exec) = event.execution.as_ref() else {
            continue;
        };
        if exec.command.trim().is_empty() {
            continue;
        }
        let id = if exec.id.trim().is_empty() { event.id.clone() } else { exec.id.clone() };
        if !seen.insert(id.clone()) {
            continue;
        }
        records.push(ExecutionRecord {
            id,
            command: exec.command.clone(),
            cwd: exec.cwd.clone(),
            started_at: exec.started_at,
            ended_at: exec.ended_at,
            exit_code: exec.exit_code,
            result_source: exec.result_source.clone(),
            output_ref: exec.output_ref.clone(),
            output_excerpt: exec.output_excerpt.clone(),
            event_id: event.id.clone(),
        });
    }
    records
}

fn evidence_status(exec: &crate::events::ExecutionEvidence) -> TestStatus {
    if !crate::events::RELIABLE_RESULT_SOURCES.contains(&exec.result_source.as_str()) {
        return TestStatus::Unknown;
    }
    match exec.exit_code {
        Some(0) => TestStatus::Passed,
        Some(_) => TestStatus::Failed,
        None => TestStatus::Unknown,
    }
}

fn extract_tests(events: &[NormalizedEvent]) -> Vec<TestResult> {
    let mut tests = Vec::new();
    let mut legacy = HashMap::new();
    let mut seen = HashSet::new();
    for event in events.iter().filter(|e| e.event_type == "tool.completed") {
        let (cmd, mut status) = if let Some(exec) = &event.execution {
            let id = if exec.id.trim().is_empty() { &event.id } else { &exec.id };
            if !seen.insert(id) {
                continue;
            }
            let cmd = exec.command.trim();
            let trusted = cmd.chars().count() < crate::events::MAX_COMMAND_CHARS && standalone(cmd).is_some();
            (cmd, if trusted { evidence_status(exec) } else { TestStatus::Unknown })
        } else {
            (event.excerpt.intent.trim(), check_status(event))
        };
        if status == TestStatus::Unknown {
            let lower = format!("{} {}", cmd, event.excerpt.diff_head).to_ascii_lowercase();
            if !TESTS.iter().any(|(marker, _)| lower.contains(marker)) {
                continue;
            }
        }
        let name = if cmd.is_empty() {
            format!("{} test command", event.tool_name)
        } else if cmd.chars().count() > 160 {
            let prefix = truncate_chars(cmd, 142);
            // Never let a cropped flag turn a build-only command into a test run.
            when!(check(&prefix) != check(cmd) => status = TestStatus::Unknown);
            format!("{prefix}…#{}", short_id(cmd, 16))
        } else {
            cmd.to_owned()
        };
        let result = TestResult { name, status, evidence: event.id.clone() };
        if event.execution.is_none() {
            if let Some(&index) = legacy.get(&result.name) {
                if status != TestStatus::Unknown {
                    tests[index] = result;
                }
                continue;
            }
            legacy.insert(result.name.clone(), tests.len());
        }
        tests.push(result);
    }
    tests
}

// Only attribute a process result to a single recognized check. A mention in
// a diff, shell pipeline, "echo cargo test" or error wording is not a result.
fn standalone(cmd: &str) -> Option<Check> {
    let inspect = |a| matches!(a, "--help" | "--version" | "--dry-run" | "--list" | "--list-tests" | "--collect-only" | "--co" | "-h");
    return_if!(cmd.contains(['\n', '\r', '|', '&', ';', '`', '$', '>', '<', '#']) || cmd.split_ascii_whitespace().any(inspect), None);
    check(cmd).map(|(_, kind)| kind)
}

fn check_status(event: &NormalizedEvent) -> TestStatus {
    let cmd = event.excerpt.intent.trim();
    let single = matches!(event.tool_name.as_str(), "bash" | "powershell")
        && event.excerpt.intent.chars().count() < MAX_INTENT_CHARS
        && standalone(cmd.strip_prefix("$ ").unwrap_or(cmd).trim()).is_some();
    match (single, event.excerpt.exit_code) {
        (true, Some(0)) => TestStatus::Passed,
        (true, Some(_)) => TestStatus::Failed,
        _ => TestStatus::Unknown,
    }
}

pub fn changes_from_events(events: &[NormalizedEvent], git_error: Option<String>) -> ChangeSet {
    let paths = events.iter().filter(|e| crate::gate::is_write_event(e)).flat_map(|e| &e.excerpt.files).map(|s| s.trim());
    let change = |path: &str| FileChange { path: path.to_owned(), ..Default::default() };
    let files = paths.filter(|s| !s.is_empty()).sorted_unstable().dedup().map(change).collect_vec();
    let scope = if files.is_empty() { ChangeScope::Unavailable } else { ChangeScope::AgentEvents };
    ChangeSet { scope, files, collection_error: git_error, ..Default::default() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::{Excerpt, SCHEMA};

    fn event(id: &str, event_type: &str, session: &str, ts: i64, intent: &str) -> NormalizedEvent {
        NormalizedEvent {
            schema: SCHEMA.into(),
            id: id.into(),
            emitter: "test-adapter".into(),
            event_type: event_type.into(),
            tool_name: if event_type == "tool.completed" { "bash".into() } else { String::new() },
            ts,
            project_path: "C:/repo/app".into(),
            session_id: session.into(),
            execution: None,
            excerpt: Excerpt { intent: intent.into(), ..Default::default() },
        }
    }

    #[test]
    fn only_attributable_command_results_count_and_latest_retry_wins() {
        let run = |cmd: &str, code: Option<i32>| {
            let mut ev = event("one", "tool.completed", "a", 1, cmd);
            ev.excerpt.exit_code = code;
            ev
        };
        for cmd in [
            "echo cargo test failed",
            "npm test:watch",
            "npm test && true",
            "cargo test | tee log",
            "pytest; false",
            "npm test\nexit 1",
            "cargo test $(whoami)",
            "cargo test --help",
            "pytest --version",
            "pytest --collect-only",
            "python -m pytest --co",
            "dotnet test --list-tests",
            "cargo test -- --list",
            "npm run lint --dry-run",
            "node --test -h",
            &format!("npm test {}", "a".repeat(500)),
        ] {
            assert_eq!(check_status(&run(cmd, Some(3))), TestStatus::Unknown);
        }
        let mut ps = run("$ npm run typecheck", Some(7));
        ps.tool_name = "powershell".into();
        assert_eq!(check_status(&ps), TestStatus::Failed);
        ps.excerpt.exit_code = Some(0);
        assert_eq!(check_status(&ps), TestStatus::Passed);
        ps.excerpt.intent.push_str(" ; exit 0");
        assert_eq!(check_status(&ps), TestStatus::Unknown);
        let mut edit = run("cargo test", Some(33));
        edit.tool_name = "edit".into();
        assert_eq!(check_status(&edit), TestStatus::Unknown);
        let cmd = "$ cargo test --locked";
        let failed = run(cmd, Some(101));
        assert_eq!(extract_tests(&[failed.clone(), run(cmd, None)])[0].status, TestStatus::Failed);
        let mut passed = run(cmd, Some(0));
        passed.id = "retry".into();
        let results = extract_tests(&[failed, passed]);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].status, TestStatus::Passed);
        assert_eq!(results[0].evidence, "retry");
        assert_eq!(check_status(&run("pytest", None)), TestStatus::Unknown);
        let common = format!("cargo test {}", "x".repeat(180));
        let long = extract_tests(&[run(&format!("{common}a"), Some(1)), run(&format!("{common}b"), Some(0))]);
        assert_eq!(long.len(), 2);
        assert!(long.iter().all(|t| t.name.chars().count() == 160));
        assert!(long.iter().any(|t| t.status == TestStatus::Failed));
    }

    #[test]
    fn compile_only_is_a_build_even_when_its_tests_fail_to_compile() {
        for cmd in ["cargo test --no-run", "$ cargo test --workspace --no-run", "go test -c ./..."] {
            let mut ev = event("compile", "tool.completed", "a", 9, cmd);
            ev.excerpt.exit_code = Some(1);
            let result = extract_tests(&[ev]).pop().unwrap();
            assert_eq!(result.status, TestStatus::Failed);
            assert!(matches!(check(&result.name), Some((_, Check::CompileTests))));
        }
        assert!(matches!(check("cargo build"), Some((_, Check::Build))));
        let mut long = event("compile", "tool.completed", "a", 9, &format!("cargo test -p {} --no-run", "x".repeat(162)));
        long.excerpt.exit_code = Some(0);
        assert_eq!(extract_tests(&[long])[0].status, TestStatus::Unknown);
    }

    #[test]
    fn precise_build_evidence_and_no_synthetic_test_results() {
        let run = |command: &str, code| {
            let mut e = event("check", "tool.completed", "a", 9, command);
            e.excerpt.exit_code = code;
            e
        };
        for cmd in [
            "npm run build",
            "$ cargo check --all",
            "cargo clippy -- -D warnings",
            "pnpm run type-check",
            "yarn lint",
            "tsc --noEmit",
            "go build ./...",
            "dotnet build",
            "cargo build --release",
            "pnpm typecheck",
            "./gradlew test",
            r".\gradlew.bat test",
            "node --test tests/demo.js",
        ] {
            assert_eq!(extract_tests(&[run(cmd, Some(1))])[0].status, TestStatus::Failed, "{cmd}");
            assert_eq!(extract_tests(&[run(cmd, Some(0))])[0].status, TestStatus::Passed, "{cmd}");
        }
        for cmd in [
            "echo npm run build",
            "npm run build:docs",
            "npm build",
            "cargo check | tee log",
            "pnpm run build && false",
            "npm run build\nexit 77",
            "yarn typecheck; false",
            "cd build",
            "cargo clean",
        ] {
            assert!(extract_tests(&[run(cmd, Some(1))]).is_empty(), "{cmd}");
        }
        let mut edit = run("cargo build", Some(1));
        edit.tool_name = "edit".into();
        let mut mention = run("git diff", Some(1));
        mention.excerpt.diff_head = "npm run build".into();
        assert!(extract_tests(&[edit, mention, run("cargo build", None)]).is_empty());
    }

    #[test]
    fn quiet_time_accounts_for_aborts_without_reusing_their_evidence() {
        let history = |end: i64| {
            VecDeque::from([
                event("last", "turn.ended", "a", 100, ""),
                event("noise", "turn.aborted", "a", 700, "not part of the next result"),
                event("start", "turn.started", "a", 1200, ""),
                event("other", "tool.completed", "b", 2000, "npm test"),
                event("done", "turn.ended", "a", end, ""),
            ])
        };
        let short = aggregate_at_boundary(&history(1300), "done").unwrap().work_unit;
        assert_eq!(short.start_at, 1200);
        assert_eq!(short.active_since, Some(700));
        assert_eq!(short.events, ["start", "done"]);
        let long = aggregate_at_boundary(&history(2100), "done").unwrap().work_unit;
        assert_eq!(long.active_since, Some(2100));
        assert_eq!(long.events, short.events);
    }

    #[test]
    fn closes_only_current_session_since_previous_turn() {
        let events = VecDeque::from([
            event("a1", "tool.completed", "a", 1, "edit old"),
            event("a-end-1", "turn.ended", "a", 2, "回合结束"),
            event("b1", "tool.completed", "b", 3, "other session"),
            event("a2", "tool.completed", "a", 4, "edit new"),
            event("a-end-2", "turn.ended", "a", 5, "回合结束"),
        ]);
        let completed = aggregate_at_boundary(&events, "a-end-2").unwrap();
        assert_eq!(completed.work_unit.events, vec!["a2", "a-end-2"]);
        assert_eq!(completed.work_unit.goal, "edit new");
    }

    #[test]
    fn same_second_tool_event_before_boundary_is_included() {
        let events =
            VecDeque::from([event("late-tool", "tool.completed", "a", 10, "cargo test"), event("end", "turn.ended", "a", 10, "回合结束")]);
        let completed = aggregate_at_boundary(&events, "end").unwrap();
        assert_eq!(completed.work_unit.events, vec!["late-tool", "end"]);
        assert_eq!(completed.work_unit.tests.len(), 1);
        assert_eq!(completed.work_unit.tests[0].status, TestStatus::Unknown);
    }

    #[test]
    fn later_same_second_boundary_does_not_steal_previous_turn() {
        let events = VecDeque::from([
            event("tool-1", "tool.completed", "a", 10, "first edit"),
            event("end-1", "turn.ended", "a", 10, "回合结束"),
            event("tool-2", "tool.completed", "a", 10, "second edit"),
            event("end-2", "turn.ended", "a", 10, "回合结束"),
        ]);
        let first = aggregate_at_boundary(&events, "end-1").unwrap();
        let second = aggregate_at_boundary(&events, "end-2").unwrap();
        assert_eq!(first.work_unit.events, vec!["tool-1", "end-1"]);
        assert_eq!(second.work_unit.events, vec!["tool-2", "end-2"]);
    }

    #[test]
    fn codex_boundary_can_form_single_event_unit() {
        let events = VecDeque::from([event("codex-end", "turn.ended", "thread-1", 10, "Codex 收尾:implemented parser")]);
        let completed = aggregate_at_boundary(&events, "codex-end").unwrap();
        assert_eq!(completed.work_unit.events, vec!["codex-end"]);
        assert!(completed.work_unit.goal.contains("implemented parser"));
    }

    #[test]
    fn subagent_stop_does_not_close_main_turn() {
        let subagent = event("sub", "turn.ended", "a", 2, "子代理回合结束");
        assert!(!is_completion_boundary(&subagent));
        let events =
            VecDeque::from([event("tool", "tool.completed", "a", 1, "edit"), subagent, event("end", "turn.ended", "a", 3, "回合结束")]);
        let completed = aggregate_at_boundary(&events, "end").unwrap();
        assert_eq!(completed.work_unit.events.len(), 3);
    }

    #[test]
    fn session_end_after_turn_does_not_create_empty_duplicate() {
        let events = VecDeque::from([
            event("tool", "tool.completed", "a", 1, "edit"),
            event("turn", "turn.ended", "a", 2, "回合结束"),
            event("session", "session.ended", "a", 3, "会话结束(other)"),
        ]);
        assert!(aggregate_at_boundary(&events, "session").is_none());
    }

    #[test]
    fn workunit_id_is_deterministic_for_boundary() {
        let events = VecDeque::from([event("end", "turn.ended", "a", 1, "done")]);
        let first = aggregate_at_boundary(&events, "end").unwrap();
        let second = aggregate_at_boundary(&events, "end").unwrap();
        assert_eq!(first.work_unit.id, second.work_unit.id);
    }

    #[test]
    fn event_fallback_only_claims_write_files() {
        let mut read = event("read", "tool.completed", "a", 1, "inspect");
        read.tool_name = "read".into();
        read.excerpt.files = vec!["src/read-only.rs".into()];
        let mut edit = event("edit", "tool.completed", "a", 2, "change");
        edit.tool_name = "edit".into();
        edit.excerpt.files = vec!["src/changed.rs".into()];
        let changes = changes_from_events(&[read, edit], None);
        assert_eq!(changes.scope, ChangeScope::AgentEvents);
        assert_eq!(changes.files.len(), 1);
        assert_eq!(changes.files[0].path, "src/changed.rs");
    }

    #[test]
    fn same_session_id_from_different_agents_does_not_mix() {
        let mut claude = event("claude", "tool.completed", "shared", 1, "edit");
        claude.emitter = "claude-code-bridge".into();
        let mut opencode = event("opencode", "tool.completed", "shared", 2, "edit");
        opencode.emitter = "opencode-plugin".into();
        let mut boundary = event("end", "turn.ended", "shared", 3, "回合结束");
        boundary.emitter = "opencode-plugin".into();
        let completed = aggregate_at_boundary(&VecDeque::from([claude, opencode, boundary]), "end").unwrap();
        assert_eq!(completed.work_unit.events, vec!["opencode", "end"]);
    }
    fn exec_event(id: &str, session: &str, ts: i64, command: &str, exec_id: &str, exit_code: Option<i32>, source: &str) -> NormalizedEvent {
        let mut event = event(id, "tool.completed", session, ts, &format!("$ {command}"));
        event.execution = Some(crate::events::ExecutionEvidence {
            id: exec_id.into(),
            command: command.into(),
            cwd: "C:/repo/app".into(),
            started_at: ts,
            ended_at: ts,
            exit_code,
            result_source: source.into(),
            output_ref: format!("transcript#{exec_id}"),
            output_excerpt: "test output".into(),
        });
        event
    }

    #[test]
    fn keeps_every_execution_and_derives_status_from_exit_code() {
        let events = VecDeque::from([
            exec_event("e1", "a", 10, "cargo test", "call-1", Some(1), "transcript"),
            exec_event("e2", "a", 11, "cargo test", "call-2", Some(0), "transcript"),
            event("end", "turn.ended", "a", 12, "回合结束"),
        ]);
        let completed = aggregate_at_boundary(&events, "end").unwrap();
        assert_eq!(completed.work_unit.executions.len(), 2);
        assert_eq!(completed.work_unit.tests.len(), 2);
        let current = completed.work_unit.checks().collect_vec();
        assert_eq!(current.len(), 1);
        assert_eq!(current[0].status, TestStatus::Passed);
        assert_eq!(current[0].evidence, "e2");
        assert_eq!(completed.work_unit.tests[0].status, TestStatus::Failed);
        assert_eq!(completed.work_unit.tests[1].status, TestStatus::Passed);
        assert_eq!(completed.work_unit.tests[0].evidence, "e1");
        assert_eq!(completed.work_unit.executions[0].output_ref, "transcript#call-1");
    }

    #[test]
    fn duplicate_execution_id_is_deduped() {
        let events = VecDeque::from([
            exec_event("e1", "a", 10, "cargo test", "call-1", Some(1), "transcript"),
            exec_event("e1-retry", "a", 11, "cargo test", "call-1", Some(1), "transcript"),
            event("end", "turn.ended", "a", 12, "回合结束"),
        ]);
        let completed = aggregate_at_boundary(&events, "end").unwrap();
        assert_eq!(completed.work_unit.executions.len(), 1);
        assert_eq!(completed.work_unit.tests.len(), 1);
    }

    #[test]
    fn execution_cannot_bypass_the_single_check_rule_or_fall_back_to_an_excerpt() {
        for (command, source) in [("cargo test && echo ok", "transcript"), ("cargo test --help", "adapter"), ("cargo test", "unknown")] {
            let mut e = exec_event("one", "a", 10, command, "call-1", Some(1), source);
            e.excerpt.exit_code = Some(0);
            let checks = extract_tests(&[e.sanitize().unwrap()]);
            assert_eq!(checks[0].status, TestStatus::Unknown);
        }
    }

    #[test]
    fn unreliable_source_never_claims_a_result() {
        let events = VecDeque::from([
            exec_event("e1", "a", 10, "cargo test", "call-1", Some(0), "unknown"),
            event("end", "turn.ended", "a", 11, "回合结束"),
        ]);
        let completed = aggregate_at_boundary(&events, "end").unwrap();
        assert_eq!(completed.work_unit.executions.len(), 1);
        assert_eq!(completed.work_unit.tests[0].status, TestStatus::Unknown);
    }

    #[test]
    fn legacy_event_without_execution_stays_unknown() {
        let events = VecDeque::from([event("t1", "tool.completed", "a", 10, "cargo test"), event("end", "turn.ended", "a", 11, "回合结束")]);
        let completed = aggregate_at_boundary(&events, "end").unwrap();
        assert!(completed.work_unit.executions.is_empty());
        assert_eq!(completed.work_unit.tests.len(), 1);
        assert_eq!(completed.work_unit.tests[0].status, TestStatus::Unknown);
    }

    #[test]
    fn old_workunit_json_without_executions_still_loads() {
        let json = r#"{
            "id": "wu_1", "projectId": "proj_1", "sessionId": "s1", "goal": "g",
            "mode": "control", "startAt": 1, "endAt": 2, "events": [],
            "changeSet": {"files": [], "scope": "unavailable"}, "tests": []
        }"#;
        let unit: WorkUnit = serde_json::from_str(json).unwrap();
        assert!(unit.executions.is_empty());
    }
}
