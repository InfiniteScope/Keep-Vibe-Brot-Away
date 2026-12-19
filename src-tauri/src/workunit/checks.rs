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

pub(super) fn inspection_only(cmd: &str) -> bool {
    arguments(cmd).any(|arg| {
        let flag = arg.split_once('=').map_or(arg, |(key, _)| key);
        matches!(flag, "--help" | "-h" | "--version" | "--dry-run")
            || matches!(flag, "--list" | "--list-tests" | "--listTests" | "--collect-only" | "--collectonly" | "--co")
            || (cmd.starts_with("go test") && matches!(flag, "-list" | "-test.list" | "--test.list"))
    })
}

fn identify(name: &str) -> Option<Class> {
    use Class::*;
    let cmd = name.strip_prefix("$ ").unwrap_or(name).trim();
    let starts = |s: &str| cmd.strip_prefix(s).is_some_and(|t| t.is_empty() || t.starts_with([' ', '\t']));
    if let Some(&(_, label)) = TESTS.iter().find(|(s, _)| starts(s)) {
        return Some(match label {
            Rust if arguments(cmd).take_while(|a| *a != "--").contains(&"--no-run") => RustCompile,
            Go if arguments(cmd).take_while(|a| !matches!(*a, "--" | "-args" | "--args")).contains(&"-c") => GoCompile,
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
    TESTS.iter().any(|(marker, _)| text.contains(marker))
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

    fn new(test: &TestResult, execution: Option<&ExecutionRecord>, anonymous_unit: Option<&str>) -> Self {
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
        for part in [scope, &path, command].into_iter().chain(anonymous_unit) {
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
}

impl CheckOutcome<'_> {
    // Tied seconds and incomparable clocks retain the ingestion order.
    pub fn predates(&self, previous: Option<i64>) -> bool {
        self.ended_at.zip(previous).is_some_and(|(at, prior)| at < prior)
    }
}

impl WorkUnit {
    /// Resolve execution evidence without mutating the original callback log.
    /// A delayed callback can legitimately predate this turn's first event.
    pub(crate) fn check_outcomes(&self) -> BTreeMap<CheckKey, CheckOutcome<'_>> {
        if self.tests.is_empty() {
            return BTreeMap::new();
        }
        let events = self.events.iter().collect::<HashSet<_>>();
        let executions: HashMap<_, _> = self.executions.iter().map(|e| (&e.event_id, e)).collect();
        // The fallback groups one emitter's events into a turn, but does not
        // prove that two anonymous turns belong to the same session.
        let anonymous = self.session_id.trim().is_empty()
            || self.session_id.strip_prefix("emitter:").is_some_and(|name| self.agent.is_empty() || name == self.agent);
        let mut latest = BTreeMap::<CheckKey, CheckOutcome>::new();
        for test in self.tests.iter().filter(|t| !t.evidence.is_empty() && events.contains(&t.evidence)) {
            let execution = executions.get(&test.evidence).copied();
            let key = CheckKey::new(test, execution, anonymous.then_some(&self.id));
            let ended_at = execution
                .and_then(|e| ((1..=self.end_at).contains(&e.ended_at) && (0..=e.ended_at).contains(&e.started_at)).then_some(e.ended_at));
            let result = CheckOutcome { test, ended_at };
            if latest.get(&key).is_none_or(|old| {
                test.status != TestStatus::Unknown && (old.test.status == TestStatus::Unknown || !result.predates(old.ended_at))
            }) {
                latest.insert(key, result);
            }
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
