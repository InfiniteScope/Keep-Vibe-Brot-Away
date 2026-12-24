//! WorkUnit domain model and turn-boundary aggregation.
//!
//! The normalized event log remains the ingestion protocol. This module raises
//! those low-level events into one complete Agent turn.

mod checks;
pub(crate) use checks::{Check, CheckKey, check};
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
    /// Legacy reviews have no batch. A stored workspace proof must match the
    /// recorded baseline and changed files, never a separate commit range.
    pub(crate) complete_review(&self) -> Option<&review::Review> =
        self.review.as_ref().filter(|r| {
            self.scope == ChangeScope::WorktreeAtTurnEnd
                && self.collection_error.is_none()
                && r.evidence.as_ref().is_none_or(|b| {
                    b.range.is_none() && b.base == self.base_ref && b.files.iter().all(|p| self.files.iter().any(|f| f.path == p.path))
                })
        });
}

queries! { in WorkUnit;
    pub(crate) activity_key(&self) -> String = crate::events::session_key(&self.agent, &self.session_id);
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

/// 每条执行记录都保留，只按执行 ID 去重；重传同一执行不会变成两次运行。
fn extract_executions(events: &[NormalizedEvent]) -> Vec<ExecutionRecord> {
    let mut seen = HashSet::new();
    let mut records = Vec::new();
    // Use the same callbacks as extract_tests. A tool.started payload is
    // retained in the event log, but must not reserve the completion's ID.
    for event in events.iter().filter(|e| e.event_type == "tool.completed") {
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

fn evidence_status(command: &str, source: &str, exit: Option<i32>) -> TestStatus {
    // Truncation can land on spaces before an unseen shell operator.
    if !crate::events::RELIABLE_RESULT_SOURCES.contains(&source)
        || command.chars().count() >= crate::events::MAX_COMMAND_CHARS
        || standalone(command.trim()).is_none()
    {
        return TestStatus::Unknown;
    }
    match exit {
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
            (exec.command.trim(), evidence_status(&exec.command, &exec.result_source, exec.exit_code))
        } else {
            (event.excerpt.intent.trim(), check_status(event))
        };
        if status == TestStatus::Unknown {
            let lower = format!("{} {}", cmd, event.excerpt.diff_head).to_ascii_lowercase();
            if !checks::mentions_test(&lower) {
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
    return_if!(cmd.contains(['\n', '\r', '|', '&', ';', '`', '$', '>', '<', '#']) || checks::inspection_only(cmd), None);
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
    fn quoted_flags_and_listing_do_not_supply_test_results() {
        for cmd in [
            "go test -list .",
            "go test ./... -list=.",
            "go test '-list' Foo",
            r#"go test "-list=TestFoo""#,
            r#"cargo test -- "--list""#,
            "pytest '--collect-only'",
            "python -m pytest --collectonly",
            "npm test -- --listTests",
            "node --test '-h'",
        ] {
            for code in [0, 1] {
                let mut legacy = event("legacy", "tool.completed", "a", 9, cmd);
                legacy.excerpt.exit_code = Some(code);
                for e in [legacy, exec_event("exec", "a", 9, cmd, "one", Some(code), "adapter")] {
                    assert_eq!(extract_tests(&[e])[0].status, TestStatus::Unknown, "{cmd}");
                }
            }
        }
    }

    #[test]
    fn quoted_flags_respect_tool_boundaries_without_changing_command_identity() {
        for (cmd, expected) in [
            (r#"cargo test "--no-run""#, Check::CompileTests),
            ("cargo test '--no-run'", Check::CompileTests),
            ("go test '-c' ./...", Check::CompileTests),
            ("go test -args '-c'", Check::Test),
            (r#"cargo test "--" --no-run"#, Check::Test),
            (r#"cargo test -- "--no-run""#, Check::Test),
            (r#"cargo test "a --no-run b""#, Check::Test),
            (r#"pytest -k "x --list y""#, Check::Test),
        ] {
            let e = exec_event("exec", "a", 9, cmd, "one", Some(0), "adapter");
            let result = extract_tests(&[e]).pop().unwrap();
            assert_eq!(result.status, TestStatus::Passed, "{cmd}");
            assert_eq!(result.name, cmd);
            assert_eq!(check(cmd).unwrap().1, expected, "{cmd}");
        }
        let events = VecDeque::from([
            exec_event("a1", "a", 9, "cargo test --no-run", "one", Some(1), "adapter"),
            exec_event("a2", "a", 9, "cargo test '--no-run'", "two", Some(0), "adapter"),
            event("end", "turn.ended", "a", 10, "done"),
        ]);
        let unit = aggregate_at_boundary(&events, "end").unwrap().work_unit;
        assert_eq!(unit.scoped_checks().len(), 2);
        assert!(unit.scoped_checks().keys().all(|k| k.describe().unwrap().1 == Check::CompileTests));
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
    fn an_execution_start_never_steals_the_completed_scope_or_result() {
        let mut start = exec_event("start", "a", 10, "cargo test", "call-1", None, "unknown");
        start.event_type = "tool.started".into();
        let mut end = event("end", "turn.ended", "a", 12, "done");
        let running = aggregate_at_boundary(&VecDeque::from([start.clone(), end.clone()]), "end").unwrap().work_unit;
        assert!(running.executions.is_empty(), "a later completion would be discarded as a replay");
        let mut done = exec_event("done", "a", 11, "npm test", "call-1", Some(1), "transcript");
        done.execution.as_mut().unwrap().cwd = "C:/repo/web".into();
        let mut hook = event("hook", "tool.completed", "a", 12, "npm test");
        hook.excerpt.exit_code = Some(0);
        end.ts = 13;
        let unit = aggregate_at_boundary(&VecDeque::from([start, done, hook, end]), "end").unwrap().work_unit;
        assert_eq!(unit.events, ["start", "done", "hook", "end"]);
        assert_eq!(unit.executions.len(), 1);
        let result = &unit.executions[0];
        assert_eq!((&*result.event_id, &*result.command, &*result.cwd), ("done", "npm test", "C:/repo/web"));
        let outcomes = unit.check_outcomes();
        assert_eq!(outcomes.len(), 2);
        let (_, scoped) = outcomes.iter().find(|(k, _)| k.scoped).unwrap();
        assert_eq!((scoped.test.status, scoped.ended_at), (TestStatus::Failed, Some(11)));
    }

    #[test]
    fn an_adapter_reusing_event_ids_does_not_transfer_an_exit_code_or_an_unknown_directory() {
        let mut fail = exec_event("reused", "a", 10, "npm test", "call-1", Some(1), "adapter");
        let mut pass = exec_event("reused", "a", 11, "cargo test", "call-2", Some(0), "adapter");
        let clean = exec_event("unique", "a", 11, "go test", "call-3", Some(0), "adapter");
        let end = event("end", "turn.ended", "a", 12, "done");
        let mixed = VecDeque::from([fail.clone(), pass.clone(), clean, end.clone()]);
        let unit = aggregate_at_boundary(&mixed, "end").unwrap().work_unit;
        assert_eq!(unit.tests.len(), 3);
        assert_eq!(unit.executions.len(), 3);
        assert_eq!(unit.checks().map(|t| &*t.name).collect_vec(), ["go test"]);

        pass.execution.as_mut().unwrap().command = "npm test".into();
        let next = event("next", "turn.ended", "a", 14, "done");
        for cwd in [String::new(), "a".repeat(crate::events::MAX_CWD_CHARS), "C:/repo/web".into()] {
            fail.execution.as_mut().unwrap().cwd.clone_from(&cwd);
            pass.execution.as_mut().unwrap().cwd.clone_from(&cwd);
            let turns = VecDeque::from([fail.clone(), end.clone(), pass.clone(), next.clone()]);
            let key = |id| *aggregate_at_boundary(&turns, id).unwrap().work_unit.scoped_checks().first_key_value().unwrap().0;
            assert_eq!(key("end") == key("next"), cwd == "C:/repo/web");
        }
    }

    #[test]
    fn a_cropped_command_ending_in_whitespace_cannot_supply_a_result() {
        for exit in [0, 1] {
            let cmd = format!("npm test {} && echo done", "例".repeat(crate::events::MAX_COMMAND_CHARS - 10));
            let e = exec_event("exec", "a", 9, &cmd, "one", Some(exit), "adapter").sanitize().unwrap();
            assert!(e.execution.as_ref().unwrap().command.ends_with(' '));
            assert_eq!(extract_tests(&[e])[0].status, TestStatus::Unknown);
        }
    }

    #[test]
    fn a_hook_cannot_claim_the_directory_of_a_different_tool_callback() {
        let mut hook = event("shared", "tool.completed", "a", 5, "npm test");
        hook.excerpt.exit_code = Some(0);
        let other = exec_event("shared", "a", 6, "echo hello", "independent", Some(0), "adapter");
        let end = event("end", "turn.ended", "a", 7, "done");
        let u = aggregate_at_boundary(&VecDeque::from([hook, other, end]), "end").unwrap().work_unit;
        assert_eq!(u.tests.len(), 1);
        assert_eq!(u.executions.len(), 1);
        assert_eq!(u.checks().count(), 0);
    }

    #[test]
    fn non_running_tool_modes_never_verify_a_test_or_a_build() {
        for cmd in [
            "node --test -v",
            "node --test --completion-bash",
            "node --test '--completion_bash'",
            "node --test --v8_options",
            "python -m unittest -vh",
            "python -m unittest -qfh",
            "python -m unittest discover -bhv",
            "python -m unittest --he",
            "tsc --noEmit --showConfig",
            "tsc --noEmit --listFilesOnly",
            "tsc --noEmit --noCheck",
            "tsc --noEmit --all",
            "tsc --noEmit --init",
            "tsc --noEmit --HELP",
            "tsc --noEmit --VERSION",
            "tsc --noEmit -listFilesOnly",
            "tsc --noEmit --H",
            "tsc --noEmit -V",
            "tsc --noEmit --all false --showConfig",
            "tsc --noEmit --help --all false",
            "gradle test -m",
            "./gradlew test --test-dry-run",
            "gradlew.bat test -x test",
            r".\gradlew.bat test --exclude-task=test",
            "mvn test -DskipTests",
            "mvn test -Dmaven.test.skip=true",
            "go test ./... -n",
            "go build -n ./...",
            "dotnet test -t",
            "python -m pytest --fixtures",
            "pytest --setup-plan",
            "pytest --setup-only",
        ] {
            assert!(check(cmd).is_some(), "{cmd}");
            for code in [0, 1] {
                let mut legacy = event("legacy", "tool.completed", "a", 9, cmd);
                legacy.excerpt.exit_code = Some(code);
                for e in [legacy, exec_event("exec", "a", 9, cmd, "one", Some(code), "adapter")] {
                    assert!(extract_tests(&[e]).iter().all(|t| t.status == TestStatus::Unknown), "{cmd}");
                }
            }
        }
    }

    #[test]
    fn command_spacing_preserves_class_and_exact_identity_while_short_flags_remain_tool_specific() {
        for (cmd, kind) in [
            ("cargo  test --no-run", Check::CompileTests),
            ("go\ttest ./... -c", Check::CompileTests),
            ("go test ./... -c=true", Check::CompileTests),
            ("go test -args -c", Check::Test),
            ("go test ./... -c=false", Check::Test),
            ("node --test --test-name-pattern '-v example'", Check::Test),
            ("node --test -- --completion-bash", Check::Test),
            ("node --test --test-name-pattern=--completion-bash", Check::Test),
            ("python -m unittest -vkh", Check::Test),
            ("python -m unittest -khelp", Check::Test),
            ("python -m unittest -- -vh", Check::Test),
            ("pytest -v -m smoke", Check::Test),
            ("python -m pytest -m integration", Check::Test),
            ("mvn test -DskipTests=false", Check::Test),
            ("./gradlew test -x lint", Check::Test),
            ("tsc --noEmit --listFiles", Check::Types),
            ("tsc --noEmit --init false", Check::Types),
            ("tsc --noEmit --help false", Check::Types),
            ("tsc --noEmit --all false --version false", Check::Types),
            ("tsc --noEmit --noCheck --nocheck false", Check::Types),
            ("tsc --noEmit --help -H false", Check::Types),
            ("tsc --noEmit --listFilesOnly --listFilesOnly false", Check::Types),
        ] {
            let e = exec_event("exec", "a", 9, cmd, "one", Some(0), "adapter");
            assert_eq!(check(cmd).map(|(_, k)| k), Some(kind), "{cmd}");
            assert_eq!(extract_tests(&[e]).first().map(|t| t.status), Some(TestStatus::Passed), "{cmd}");
        }
        let events = VecDeque::from([
            exec_event("a", "a", 8, "npm  run\ttest", "one", Some(1), "adapter"),
            exec_event("b", "a", 9, "npm run test", "two", Some(0), "adapter"),
            event("end", "turn.ended", "a", 10, "done"),
        ]);
        assert_eq!(aggregate_at_boundary(&events, "end").unwrap().work_unit.checks().count(), 2);
    }

    #[test]
    fn older_print_only_results_cannot_reappear_during_replay() {
        for cmd in ["node --test --completion-bash", "python -m unittest -vh", "tsc --noEmit --all"] {
            let hook = event("hook", "tool.completed", "a", 9, cmd);
            for e in [hook, exec_event("exec", "a", 9, cmd, "one", Some(0), "adapter")] {
                let test = TestResult { name: cmd.into(), status: TestStatus::Passed, evidence: e.id.clone() };
                let end = event("end", "turn.ended", "a", 10, "done");
                let mut u = aggregate_at_boundary(&VecDeque::from([e, end]), "end").unwrap().work_unit;
                u.tests = vec![test];
                assert_eq!(u.checks().count(), 0, "{cmd}");
            }
        }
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
