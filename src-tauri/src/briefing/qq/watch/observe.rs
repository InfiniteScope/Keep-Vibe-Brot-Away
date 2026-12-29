//! Observe new project turns once. File / command identities are local
//! hashes, scoped by project or by session and execution directory.
use super::*;
use signals::Signal;

fn eligible(u: &WorkUnit, key: &str) -> bool {
    crate::project_state::checks::eligible(u, key) && u.mode != WorkUnitMode::Learning
}

fn cursor(u: &WorkUnit) -> Cursor {
    Cursor { unit: u.id.clone(), at: Time::from_timestamp(u.end_at, 0).expect("eligible turn") }
}

fn window(p: &Project) -> Result<CognitionSnapshot> {
    p.check_directory().map_err(|_| INVALID)?;
    match cognition_store::load(&p.directory, &p.key).map_err(|_| INVALID)? {
        Some(snapshot) => Ok(snapshot),
        None if p.view().is_some_and(|b| b.items.is_empty() && b.qq_watches.entries.iter().all(|w| w.cursor.is_none())) => {
            Ok(CognitionSnapshot::new(p.key.clone(), Vec::new(), Vec::new()))
        }
        None => Err(UNAVAILABLE),
    }
}

pub(super) fn latest(p: &Project) -> Result<Option<Cursor>> {
    Ok(window(p)?.work_units.iter().rev().find(|u| eligible(u, &p.key)).map(cursor))
}

fn batches(u: &WorkUnit) -> impl Iterator<Item = &review::Batch> {
    [u.change_set.complete_review().and_then(|r| r.evidence.as_ref()), review::committed_batch(u)].into_iter().flatten()
}

fn identity(path: &str) -> String {
    short_id(path, 32)
}

fn paths(u: &WorkUnit) -> impl Iterator<Item = &str> {
    let changes = &u.change_set;
    let workspace =
        changes.files.iter().filter(|_| !changes.formatting_only && changes.scope != ChangeScope::Unavailable).map(|f| f.path.as_str());
    let committed = review::committed_batch(u).into_iter().flat_map(|b| b.files.iter().map(|f| f.path.as_str()));
    workspace.chain(committed).filter(|p| review::visible(p)).unique().take(128)
}

impl Watch {
    pub(super) fn start(project: &Project, id: u32, kind: Kind, origin: Option<String>) -> Result<Self> {
        let snapshot = window(project)?;
        let turns = || snapshot.work_units.iter().filter(|u| eligible(u, &project.key));
        let mut w = Watch {
            id,
            kind,
            origin: origin.clone(),
            paused: false,
            paths: Default::default(),
            checks: Default::default(),
            cursor: turns().next_back().map(cursor),
            update: None,
        };
        if let Some(origin) = origin {
            let u = turns().find(|u| u.id == origin).ok_or("原回合已不在可核对的记录中，请直接说要关注的主题。")?;
            w.paths = paths(u).take(24).map(identity).collect();
            // Only bind the whole failed check group for a check topic.
            // A general task-level test is not proof of a Redis fix.
            if matches!(kind, Kind::Related | Kind::Checks) {
                let session = session_id(u);
                let failed = u.check_outcomes().into_iter().filter(|(_, out)| out.test.status == TestStatus::Failed);
                w.checks =
                    failed.map(|(key, out)| (key.comparison_id(&session), Check { passed: false, clock: out.latest_completion() })).collect();
                reject_if!(w.checks.len() > 16, "这条记录关联的失败检查太多，请改用关注主题。");
            }
            reject_if!(kind == Kind::Related && w.paths.is_empty() && w.checks.is_empty(), UNKNOWN);
        }
        Ok(w)
    }

    // Unit order breaks ties within a second. After compaction never assign
    // the entire retained history to a newly created watch.
    fn offset(&self, units: &[&WorkUnit]) -> usize {
        let Some(c) = &self.cursor else { return 0 };
        units
            .iter()
            .rposition(|u| u.id == c.unit)
            .map_or_else(|| units.iter().rposition(|u| u.end_at <= c.at.timestamp()).map_or(0, |i| i + 1), |i| i + 1)
    }
}

pub(in crate::briefing) struct Scan {
    grant: String,
    connection: crate::codex::Connection,
    // Per-file hints. Never combine "payment" in one file with an unrelated
    // "retry" in another to claim a payment retry change.
    pairs: BTreeMap<(String, String, String, String), Vec<Signal>>,
}

impl Scan {
    fn authorized(&self, p: &Project, b: &Book) -> bool {
        let Some(app) = p.app.upgrade() else { return false };
        let core = app.core.lock();
        b.qq_options.source
            && self.grant == b.watch_revision()
            && core.connection == self.connection
            && core.settings.codex_project.as_deref().is_some_and(|v| project_key(v) == b.key)
    }
}

// This runs before rebuilding the briefings on the normal background path.
// At startup, read only the sealed project grant before considering a scan.
pub(in crate::briefing) async fn scan(p: &Arc<Project>) -> Option<Scan> {
    let state = p.app.upgrade()?;
    let b = if let Some(b) = p.view() {
        b
    } else {
        let p = p.clone();
        spawn_blocking(move || {
            let bytes = p.read_disk().ok()??;
            let b = serde_json::from_slice::<Book>(&bytes).ok()?;
            b.valid(&p.key).then(|| Arc::new(b))
        })
        .await
        .ok()??
    };
    if !b.qq_options.source || !b.qq_watches.entries.iter().any(|w| !w.paused) {
        return None;
    }
    let (path, connection, turns) = {
        let core = state.core.lock();
        let path = core.settings.codex_project.as_ref().filter(|path| project_key(path) == p.key)?;
        let units = core.projects.get(&p.key)?.work_units.iter().filter(|u| eligible(u, &p.key)).collect_vec();
        let start = b.qq_watches.entries.iter().filter(|w| !w.paused).map(|w| w.offset(&units)).min()?;
        let fresh = units[start..].iter().rev().filter(|u| batches(u).next().is_some()).take(6).map(|u| (*u).clone()).collect_vec();
        (path.clone(), core.connection, fresh)
    };
    if turns.is_empty() {
        return None;
    }
    let mut result = Scan { grant: b.watch_revision(), connection, pairs: Default::default() };
    let read = async {
        for u in turns {
            for batch in batches(&u) {
                if !result.authorized(p, &b) || p.view().is_some_and(|now| now.watch_revision() != result.grant) {
                    return;
                }
                for pair in review::revisit(&path, batch).await {
                    let signals = signals::detect(&pair.path, &pair.old, &pair.new);
                    if !signals.is_empty() {
                        result.pairs.insert(
                            (u.id.clone(), identity(&pair.path), review::fingerprint(&pair.old), review::fingerprint(&pair.new)),
                            signals,
                        );
                    }
                }
            }
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(7), read).await;
    Some(result)
}

impl Kind {
    fn matches(self, hints: &[Signal]) -> bool {
        use Signal::*;
        let has = |s| hints.contains(&s);
        match self {
            Self::Upload => has(Upload),
            Self::Offline => has(Network) || has(Offline),
            Self::Redis => has(Redis),
            Self::LoginSpeed => has(Login) && (has(Performance) || has(Redis)),
            Self::Login => has(Login),
            Self::Performance => has(Performance),
            Self::PaymentRetry => has(Payment) && has(Retry),
            Self::Payment => has(Payment),
            Self::Retry => has(Retry),
            Self::Storage => has(Storage) || has(Redis),
            Self::Permission => has(Permission),
            _ => false,
        }
    }

    // A file name or a test name supplies a lead only, never a proof of
    // behavior. Split identifiers to avoid matching "catalogin" or "bios".
    fn related(self, label: &str) -> bool {
        let mut words = Vec::new();
        for word in label.split(|c: char| !c.is_alphanumeric()) {
            let mut start = 0;
            for (at, c) in word.char_indices() {
                if at != 0 && c.is_ascii_uppercase() && word.as_bytes()[at - 1].is_ascii_lowercase() {
                    words.push(word[start..at].to_ascii_lowercase());
                    start = at;
                }
            }
            words.push(word[start..].to_ascii_lowercase());
        }
        let has = |choices: &[&str]| words.iter().any(|w| choices.contains(&w.as_str()));
        let login = has(&["login", "signin", "登录"]);
        let speed = has(&["latency", "performance", "benchmark", "bench", "perf", "性能", "延迟"]);
        let pay = has(&["payment", "payments", "pay", "checkout", "charge", "支付"]);
        let retry = has(&["retry", "retries", "idempotency", "重试"]);
        match self {
            Self::Upload => has(&["upload", "uploader", "telemetry", "上传", "上报"]),
            Self::Offline => has(&["offline", "离线"]),
            Self::Redis => has(&["redis", "ioredis"]),
            Self::LoginSpeed => login && speed,
            Self::Login => login,
            Self::Performance => speed,
            Self::PaymentRetry => pay && retry,
            Self::Payment => pay,
            Self::Retry => retry,
            Self::Storage => has(&["storage", "sqlite", "postgres", "database", "存储", "数据库"]),
            Self::Permission => has(&["permission", "permissions", "authorization", "acl", "权限"]),
            _ => false,
        }
    }
}

fn dependency(kind: Kind, u: &WorkUnit) -> Option<Reason> {
    let worktree = model::observations(u).map(|(_, o)| o);
    let committed = review::committed_batch(u).into_iter().flat_map(|b| b.checked().filter(|o| o.fresh).map(|o| &o.item));
    for item in worktree.chain(committed).filter(|o| o.kind == review::Kind::Dependency) {
        if kind == Kind::Dependency {
            return Some(Reason::Dependency);
        }
        let Some((_, verb, class)) = super::super::push::dependency(item) else { continue };
        let redis = class.contains("Redis");
        if redis && matches!(kind, Kind::Redis | Kind::Storage) {
            return Some(Reason::Dependency);
        }
        if class.contains("数据库") && kind == Kind::Storage {
            return Some(Reason::Dependency);
        }
        if kind == Kind::Offline
            && verb == "新增"
            && (redis
                || item.sources.iter().any(|s| {
                    matches!(
                        s.detail.as_str(),
                        "直接依赖 · axios" | "直接依赖 · reqwest" | "直接依赖 · pg" | "直接依赖 · mysql2" | "直接依赖 · mongodb"
                    )
                }))
        {
            return Some(Reason::RemoteDependency);
        }
    }
    None
}

impl Watch {
    fn checks(&mut self, u: &WorkUnit) -> Option<Reason> {
        let mut changed = false;
        let mut failed = false;
        let mut outcome = None;
        let session = session_id(u);
        for (key, result) in u.check_outcomes() {
            if !self.checks.is_empty() {
                let Some(check) = self.checks.get_mut(&key.comparison_id(&session)) else { continue };
                let Some(o) = result.after(check.clock) else { continue };
                check.clock = o.latest_completion();
                if matches!(o.test.status, TestStatus::Passed | TestStatus::Failed) {
                    changed = true;
                    check.passed = o.test.status == TestStatus::Passed;
                    failed |= !check.passed;
                }
            } else if self.kind == Kind::Checks || self.kind.related(&result.test.name) {
                match result.test.status {
                    TestStatus::Failed => return Some(Reason::NamedFailure),
                    TestStatus::Passed => outcome = Some(Reason::NamedPass),
                    _ => {
                        outcome.get_or_insert(Reason::Unconfirmed);
                    }
                }
            }
        }
        if !changed {
            return outcome;
        }
        Some(if failed {
            Reason::Failed
        } else if self.checks.values().all(|c| c.passed) {
            Reason::Passed
        } else {
            Reason::Partial
        })
    }

    fn find(&mut self, u: &WorkUnit, files: &[(String, &str)], hints: &[&[Signal]]) -> Option<(Reason, bool)> {
        if let Some(check) = self.checks(u) {
            return Some((check, false));
        }
        if let Some(sig) = hints.iter().filter(|s| self.kind.matches(s)).min_by_key(|s| s.contains(&Signal::Test)) {
            let reason = if sig.contains(&Signal::Test) {
                Reason::TestChange
            } else if sig.contains(&Signal::Fallback) {
                Reason::Fallback
            } else {
                Reason::Source
            };
            return Some((reason, true));
        }
        if let Some(reason) = dependency(self.kind, u) {
            return Some((reason, false));
        }
        if files.iter().any(|(_, p)| self.kind.related(p)) {
            return Some((Reason::RelatedFile, false));
        }
        if matches!(self.kind, Kind::Related) && files.iter().any(|(id, _)| self.paths.contains(id)) {
            return Some((Reason::SameFile, false));
        }
        None
    }

    fn record(&mut self, key: &str, u: &WorkUnit, reason: Reason, source: bool) {
        let at = cursor(u).at;
        // Repeated observations of one kind within a short burst have one
        // delivery ID. A failure or a subsequent successful check always
        // changes the reason and is surfaced immediately.
        let same = self
            .update
            .as_ref()
            .filter(|v| v.reason == reason && v.source == source && at >= v.at && at - v.at < chrono::Duration::minutes(15))
            .and_then(|v| v.notice.clone());
        let notice = same.unwrap_or_else(|| short_id(format!("{key}|watch|{}|{}|{reason:?}", self.id, u.id), 24));
        self.update = Some(Update { unit: u.id.clone(), at, reason, notice: Some(notice), source });
    }
}

impl Book {
    pub(in crate::briefing) fn advance_watches(&mut self, p: &Project, snapshot: &CognitionSnapshot, scan: Option<Scan>) -> bool {
        if self.qq_watches.entries.is_empty() || self.key != snapshot.project_key || self.key != p.key {
            return false;
        }
        let units = snapshot.work_units.iter().filter(|u| eligible(u, &self.key)).collect_vec();
        let Some(last) = units.last() else { return false };
        let now = cursor(last);
        let scan = scan.filter(|s| s.authorized(p, self));
        let mut active = self
            .qq_watches
            .entries
            .iter_mut()
            .filter(|w| !w.paused && w.cursor.as_ref() != Some(&now))
            .map(|w| {
                let offset = w.offset(&units);
                (w, offset)
            })
            .collect_vec();
        if active.is_empty() {
            return false;
        }
        let mut previous = BTreeMap::<String, String>::new();
        for (i, &u) in units.iter().enumerate() {
            let mut files = Vec::new();
            let mut hints = Vec::new();
            let mut covered = HashSet::new();
            for proof in batches(u).flat_map(|b| &b.files).filter(|f| review::visible(&f.path)) {
                let Some(after) = &proof.after else { continue };
                let id = identity(&proof.path);
                covered.insert(id.clone());
                if proof.before.as_ref() == Some(after) || previous.insert(id.clone(), after.clone()).as_ref() == Some(after) {
                    continue;
                }
                if let Some(before) = &proof.before
                    && let Some(s) = scan.as_ref().and_then(|s| s.pairs.get(&(u.id.clone(), id.clone(), before.clone(), after.clone())))
                {
                    hints.push(s.as_slice());
                }
                files.push((id, proof.path.as_str()));
            }
            if !active.iter().any(|(_, start)| i >= *start) {
                continue;
            }
            for path in paths(u) {
                let id = identity(path);
                if !covered.contains(&id) {
                    files.push((id, path));
                }
            }
            for (w, start) in &mut active {
                if i >= *start
                    && let Some((reason, source)) = w.find(u, &files, &hints)
                {
                    w.record(&self.key, u, reason, source);
                }
            }
        }
        for (w, _) in active {
            w.cursor = Some(now.clone());
        }
        true
    }
}
