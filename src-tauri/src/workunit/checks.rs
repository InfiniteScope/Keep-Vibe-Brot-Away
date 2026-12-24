//! Check identity is shared by per-turn summaries and later rechecks. The
//! project, agent family and session are isolated by the caller. Paths and
//! arguments never enter a reading view or the long-lived check identity.
use super::*;

// Only fixed labels and advice may leave the desktop. Arguments stay local.
catalog!(pub(crate) enum Check, advice -> &'static str {
    Test => "先定位第一处报错，区分用例失败和测试未能启动。修复后重跑原命令。",
    CompileTests => "查看编译日志中最早失败的步骤。修复后先重新编译，再运行用例。",
    Build => "先看构建日志中最早失败的步骤。修复后按相同参数重新构建。",
    Types => "先查看第一处类型错误，对照调用方传入的值和声明。修复后重跑类型检查。",
    Lint => "先核对第一条未通过的规则和对应代码。修改后重跑代码检查。",
});

catalog!(#[serde(rename_all = "camelCase")] enum Class, describe -> (&'static str, Check) {
    Rust => ("Rust", Check::Test), Node => ("Node.js", Check::Test), Python => ("Python", Check::Test),
    Npm => ("npm", Check::Test), Pnpm => ("pnpm", Check::Test), Yarn => ("Yarn", Check::Test), Pytest => ("pytest", Check::Test),
    Go => ("Go", Check::Test), DotNet => (".NET", Check::Test), Maven => ("Maven", Check::Test), Gradle => ("Gradle", Check::Test),
    RustCompile => ("Rust 测试编译", Check::CompileTests), GoCompile => ("Go 测试编译", Check::CompileTests),
    CargoCheck => ("Rust 编译检查", Check::Build), RustBuild => ("Rust 构建", Check::Build), GoBuild => ("Go 构建", Check::Build),
    DotNetBuild => (".NET 构建", Check::Build), Build => ("项目构建", Check::Build),
    Clippy => ("Clippy", Check::Lint), Lint => ("代码检查", Check::Lint),
    Types => ("类型检查", Check::Types),
});

macro_rules! tests {
    ($($label:ident => $($cmd:literal)|+),+ $(,)?) => {
        const TESTS: &[(&str, Class)] = &[$($(($cmd, Class::$label),)+)+];
    };
}
tests! {
    Rust => "cargo test", Node => "node --test", Python => "python -m unittest",
    Npm => "npm test" | "npm run test", Pnpm => "pnpm test" | "pnpm run test",
    Yarn => "yarn test" | "yarn run test", Pytest => "pytest" | "python -m pytest",
    Go => "go test", DotNet => "dotnet test", Maven => "mvn test",
    Gradle => "gradle test" | "./gradlew test" | "gradlew.bat test" | r".\gradlew.bat test",
}

// Inspect whole, simply quoted arguments without splitting a quoted filter
// into flags. The original command (including quotes) remains the check key.
fn arguments(cmd: &str) -> impl Iterator<Item = &str> {
    let mut quote = None;
    cmd.split(move |c: char| {
        if matches!(c, '\'' | '"') && quote.is_none_or(|q| q == c) {
            quote = if quote.is_some() { None } else { Some(c) };
        }
        quote.is_none() && c.is_ascii_whitespace()
    })
    .filter(|s| !s.is_empty())
    .map(|word| match word.as_bytes() {
        [q @ (b'\'' | b'"'), .., end] if q == end => &word[1..word.len() - 1],
        _ => word,
    })
}

fn go_switch(arg: &str, name: &str) -> bool {
    let Some(arg) = arg.strip_prefix("--").or_else(|| arg.strip_prefix('-')) else { return false };
    let (key, value) = arg.split_once('=').unwrap_or((arg, "true"));
    key == name && (value == "1" || value.eq_ignore_ascii_case("true") || value.eq_ignore_ascii_case("t"))
}

// TypeScript accepts either dash prefix, folds case and allows a later
// explicit false to cancel an earlier Boolean option, including its alias.
fn tsc_mode(flag: &str) -> Option<&'static str> {
    let name = flag.strip_prefix("--").or_else(|| flag.strip_prefix('-'))?;
    match name {
        "h" | "H" | "?" => Some("help"),
        "v" | "V" => Some("version"),
        _ => ["help", "version", "all", "init", "showConfig", "listFilesOnly", "noCheck"].into_iter().find(|f| f.eq_ignore_ascii_case(name)),
    }
}

fn unittest_help(flag: &str) -> bool {
    // Only skip switches that take no argument. In -vkh, h is a filter.
    matches!(flag, "--h" | "--he" | "--hel")
        || flag.strip_prefix('-').is_some_and(|s| s.trim_start_matches(['v', 'q', 'f', 'c', 'b']).starts_with('h'))
}

pub(super) fn inspection_only(cmd: &str) -> bool {
    let mut words = arguments(cmd).peekable();
    let tool = words.next().unwrap_or_default();
    let unittest = tool == "python" && matches!(test_class(cmd), Some(Class::Python));
    let mut tsc_modes = BTreeSet::new();
    let mut forwarded = false;
    while let Some(arg) = words.next() {
        if arg == "--" && (tool == "node" || unittest) {
            break;
        }
        let (flag, value) = arg.split_once('=').map_or((arg, None), |(k, v)| (k, Some(v)));
        if tool == "tsc"
            && let Some(mode) = tsc_mode(flag)
        {
            if words.peek() == Some(&"false") {
                tsc_modes.remove(mode);
            } else {
                tsc_modes.insert(mode);
            }
            continue;
        }
        if matches!(flag, "--help" | "-h" | "--version" | "--dry-run")
            || matches!(flag, "--list" | "--list-tests" | "--listTests" | "--collect-only" | "--collectonly" | "--co")
        {
            return true;
        }
        forwarded |= matches!(arg, "--" | "-args" | "--args");
        let skip = match tool {
            "node" => matches!(flag, "-v" | "--v8-options" | "--v8_options" | "--completion-bash" | "--completion_bash"),
            "python" if unittest => unittest_help(flag),
            "go" => matches!(flag, "-list" | "-test.list" | "--test.list") || !forwarded && go_switch(arg, "n"),
            "dotnet" => flag == "-t",
            "pytest" | "python" => matches!(flag, "--fixtures" | "--fixtures-per-test" | "--setup-only" | "--setup-plan"),
            "mvn" => matches!(flag, "-DskipTests" | "-Dmaven.test.skip") && !value.is_some_and(|v| v.eq_ignore_ascii_case("false")),
            "gradle" | "./gradlew" | "gradlew.bat" | r".\gradlew.bat" => {
                matches!(flag, "-m" | "--test-dry-run")
                    || matches!(flag, "-x" | "--exclude-task") && value.or_else(|| words.peek().copied()) == Some("test")
            }
            _ => false,
        };
        if skip {
            return true;
        }
    }
    !tsc_modes.is_empty()
}

fn test_class(cmd: &str) -> Option<Class> {
    TESTS.iter().find_map(|(pattern, class)| {
        let mut words = cmd.split_ascii_whitespace();
        pattern.split(' ').all(|word| words.next() == Some(word)).then_some(*class)
    })
}

fn identify(name: &str) -> Option<Class> {
    use Class::*;
    let cmd = name.strip_prefix("$ ").unwrap_or(name).trim();
    if let Some(label) = test_class(cmd) {
        return Some(match label {
            Rust if arguments(cmd).take_while(|a| *a != "--").contains(&"--no-run") => RustCompile,
            Go if arguments(cmd).take_while(|a| !matches!(*a, "--" | "-args" | "--args")).any(|a| go_switch(a, "c")) => GoCompile,
            _ => label,
        });
    }
    let mut words = cmd.split_ascii_whitespace();
    let (tool, arg) = (words.next()?, words.next()?);
    Some(match (tool, arg) {
        ("cargo", "check") => CargoCheck,
        ("cargo", "build") => RustBuild,
        ("cargo", "clippy") => Clippy,
        ("go", "build") => GoBuild,
        ("dotnet", "build") => DotNetBuild,
        ("tsc", "--noEmit") => Types,
        ("npm" | "pnpm" | "yarn", _) if arg == "run" || tool != "npm" => match if arg == "run" { words.next()? } else { arg } {
            "build" => Build,
            "typecheck" | "type-check" => Types,
            "lint" => Lint,
            _ => return None,
        },
        _ => return None,
    })
}

pub(crate) fn check(name: &str) -> Option<(&'static str, Check)> {
    identify(name).map(Class::describe)
}

pub(super) fn mentions_test(text: &str) -> bool {
    TESTS.iter().any(|(marker, _)| text.contains(marker)) || test_class(text.strip_prefix("$ ").unwrap_or(text)).is_some()
}

#[derive(Clone, Copy, Debug, Eq, Serialize, Deserialize)]
pub(crate) struct CheckKey {
    id: [u8; 16],
    class: Option<Class>,
    // v2 already included the scope tag and directory in the canonical id.
    // This newer flag only describes the provenance of a displayed result.
    #[serde(default)]
    pub(crate) scoped: bool,
}

impl PartialEq for CheckKey {
    fn eq(&self, other: &Self) -> bool {
        self.identity() == other.identity()
    }
}

impl PartialOrd for CheckKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for CheckKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.identity().cmp(&other.identity())
    }
}

impl std::hash::Hash for CheckKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.identity().hash(state);
    }
}

impl CheckKey {
    fn identity(&self) -> ([u8; 16], Option<Class>) {
        (self.id, self.class)
    }

    /// Match keys across snapshots without including display metadata.
    pub(crate) fn comparison_id(&self, session: &str) -> String {
        short_id(serde_json::to_vec(&(session, self.identity())).unwrap(), 32)
    }

    pub fn describe(self) -> Option<(&'static str, Check)> {
        self.class.map(Class::describe)
    }

    fn new(test: &TestResult, execution: Option<&ExecutionRecord>, anonymous: bool, unit: &str) -> Self {
        // Scope-less legacy hooks keep their own matching domain. A partial
        // execution cannot stand in for either a known directory or a hook.
        let (scope, path, command) = match execution {
            Some(e) if !e.cwd.trim().is_empty() && e.cwd.chars().count() < crate::events::MAX_CWD_CHARS => {
                ("cwd", crate::state::normalize_project_path(&e.cwd), e.command.as_str())
            }
            Some(e) => ("unscoped", e.event_id.clone(), e.command.as_str()),
            None => ("legacy", String::new(), test.name.as_str()),
        };
        let mut hash = blake3::Hasher::new();
        // A wrapper event ID can be reused in a different turn. Without a
        // directory, an execution is local to both the event and its turn.
        let local = (anonymous || scope == "unscoped").then_some(unit);
        for part in [scope, &path, command].into_iter().chain(local) {
            hash.update(&(part.len() as u64).to_be_bytes());
            hash.update(part.as_bytes());
        }
        let mut id = [0; 16];
        hash.finalize_xof().fill(&mut id);
        Self { id, class: identify(command), scoped: scope == "cwd" }
    }
}

pub(crate) struct CheckOutcome<'a> {
    pub test: &'a TestResult,
    pub ended_at: Option<i64>,
    // Only set when this result has no usable clock. Keep the last
    // comparable completion without assigning that time to this callback.
    pub prior_end: Option<i64>,
    unclocked: Option<&'a TestResult>,
}

impl CheckOutcome<'_> {
    pub fn latest_completion(&self) -> Option<i64> {
        self.ended_at.or(self.prior_end)
    }

    pub fn after(mut self, previous: Option<i64>) -> Option<Self> {
        if self.ended_at.zip(previous).is_some_and(|(at, prior)| at < prior) {
            // Every dated result of this turn predates the previous turn.
            // An undated callback still counts in its original arrival order.
            self.test = self.unclocked?;
            self.ended_at = None;
        }
        if self.ended_at.is_none() {
            self.prior_end = self.prior_end.max(previous);
        }
        Some(self)
    }
}

impl WorkUnit {
    /// Resolve execution evidence without mutating the original callback log.
    /// A delayed callback can legitimately predate this turn's first event.
    pub(crate) fn check_outcomes(&self) -> BTreeMap<CheckKey, CheckOutcome<'_>> {
        if self.tests.is_empty() {
            return BTreeMap::new();
        }
        let mut events = self.events.iter().counts();
        // A wrapper ID must point to at most one execution and one result.
        // Keep ambiguous callbacks in the log, but never pair a pass with
        // another command or silently downgrade it to a legacy result.
        let mut executions = HashMap::new();
        for e in &self.executions {
            if executions.insert(&e.event_id, e).is_some() {
                events.remove(&e.event_id);
            }
        }
        let mut seen = HashSet::new();
        for t in &self.tests {
            if !seen.insert(&t.evidence) {
                events.remove(&t.evidence);
            }
        }
        // The fallback groups one emitter's events into a turn, but does not
        // prove that two anonymous turns belong to the same session.
        let anonymous = self.session_id.trim().is_empty()
            || self.session_id.strip_prefix("emitter:").is_some_and(|name| self.agent.is_empty() || name == self.agent);
        let mut latest = BTreeMap::<CheckKey, CheckOutcome>::new();
        for test in self.tests.iter().filter(|t| !t.evidence.is_empty() && events.get(&t.evidence) == Some(&1)) {
            let execution = executions.get(&test.evidence).copied();
            // Retained turns may come from an older classifier. Never use a
            // summary to overrule its original evidence or upgrade an unknown.
            if matches!(test.status, TestStatus::Passed | TestStatus::Failed) {
                let supported = match execution {
                    Some(e) => evidence_status(&e.command, &e.result_source, e.exit_code) == test.status,
                    None => !inspection_only(test.name.strip_prefix("$ ").unwrap_or(&test.name)),
                };
                if !supported {
                    continue;
                }
            }
            let key = CheckKey::new(test, execution, anonymous, &self.id);
            let ended_at = execution
                .and_then(|e| ((1..=self.end_at).contains(&e.ended_at) && (0..=e.ended_at).contains(&e.started_at)).then_some(e.ended_at));
            let mut result = CheckOutcome { test, ended_at, prior_end: None, unclocked: None };
            if let Some(old) = latest.get(&key) {
                if test.status == TestStatus::Unknown {
                    continue;
                }
                if old.test.status != TestStatus::Unknown {
                    let Some(next) = result.after(old.latest_completion()) else { continue };
                    result = next;
                    result.unclocked = old.unclocked;
                }
            }
            if ended_at.is_none() {
                result.unclocked = Some(test);
            }
            latest.insert(key, result);
        }
        latest
    }

    pub(crate) fn scoped_checks(&self) -> BTreeMap<CheckKey, &TestResult> {
        self.check_outcomes().into_iter().map(|(key, result)| (key, result.test)).collect()
    }

    pub(crate) fn checks(&self) -> impl Iterator<Item = &TestResult> {
        self.check_outcomes().into_values().map(|outcome| outcome.test)
    }
}
