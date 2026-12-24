//! A checkpoint immediately before the rolling WorkUnit window. Replay the
//! remaining turns on top of it, so a late retry is still subject to the usual
//! quiet period. No file names, session IDs, commands, or excerpts are archived.
use crate::prelude::*;
use workunit::CheckKey;

records! { derive(Debug, PartialEq, Eq)
    pub(crate) struct OpenFailure {
        pub unit: String, pub at: i64, pub brief_id: String, pub session: String,
        pub original: Vec<CheckKey>, pub open: Vec<Attempt>,
        #[serde(default)] pub topic: Option<crate::briefing::Topic>,
        #[serde(default)] pub recurring: bool,
    }

    #[derive(Copy)] pub(crate) struct Attempt {
        pub key: CheckKey, pub latest: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub ended_at: Option<i64>,
        // A second failure can arrive after acceptance without either clock
        // advancing. Keep the old serialized basis for non-tied attempts.
        #[serde(default, skip_serializing_if = "Option::is_none")] pub retry: Option<u64>,
    }

    #[derive(Default)] pub(crate) struct CheckHistory {
        pub groups: Vec<OpenFailure>, pub passed: Vec<Passed>,
        // Only sessions with a still-unpublished recovery or a reused phone
        // GUID need an override. The ledger above always shows the real outcome.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        pub digests: BTreeMap<String, Digest>,
    }

    pub(crate) struct Digest {
        pub through: i64, pub unit: String, pub groups: Vec<OpenFailure>, pub fixed: BTreeSet<CheckKey>,
    }

    pub(crate) struct Passed {
        pub session: String, pub unit: String, pub at: i64, pub key: CheckKey,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub ended_at: Option<i64>,
        #[serde(default)] pub rechecked: bool,
        #[serde(default)] pub head:Option<String>, #[serde(default)] pub changed:bool,
    }
}

pub(crate) fn session_id(unit: &WorkUnit) -> String {
    short_id(unit.activity_key(), 32)
}

pub(super) fn marker(id: &str, prefix: &str, digits: usize) -> bool {
    id.strip_prefix(prefix).is_some_and(|s| s.len() == digits && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

pub(crate) fn eligible(unit: &WorkUnit, key: &str) -> bool {
    unit.project_id.strip_prefix("proj_") == Some(key)
        && marker(&unit.id, "wu_", 16)
        && !unit.session_id.is_empty()
        && (0..=253402214399).contains(&unit.end_at)
}

pub(crate) fn same_round(previous: i64, u: &WorkUnit) -> bool {
    let start = u.active_since.unwrap_or(u.start_at);
    let start = if (1..=u.end_at).contains(&start) { start } else { u.end_at };
    start < previous.saturating_add(QUIET)
}

impl OpenFailure {
    fn new(session: &str, u: &WorkUnit, original: Vec<CheckKey>, cleared: &BTreeSet<CheckKey>, set: &CheckSet) -> Self {
        let (brief_id, topic) = crate::briefing::check_brief(u);
        let recurring = original.len() == 1 && cleared.contains(&original[0]);
        let open = original.iter().map(|key| set.open[key]).collect();
        Self { unit: u.id.clone(), at: u.end_at, brief_id, topic: Some(topic), recurring, session: session.to_owned(), original, open }
    }

    fn valid(&self) -> bool {
        marker(&self.unit, "wu_", 16)
            && marker(&self.brief_id, "brief-", 24)
            && marker(&self.session, "", 32)
            && (0..=253402214399).contains(&self.at)
            && !self.open.is_empty()
            && self.original.len() <= workunit::MAX_WORKUNIT_EVENTS
            && self.open.iter().all(|a| {
                self.original.contains(&a.key)
                    && (self.at..=253402214399).contains(&a.latest)
                    && a.ended_at.is_none_or(|at| (1..=a.latest).contains(&at))
            })
    }
}

impl Digest {
    fn remove(&mut self, done: impl Fn(&CheckKey) -> bool) {
        for g in &mut self.groups {
            g.open.retain(|a| !done(&a.key));
        }
        self.groups.retain(|g| !g.open.is_empty());
    }

    pub fn settle(&mut self) {
        let fixed = std::mem::take(&mut self.fixed);
        self.remove(|key| fixed.contains(key));
    }

    fn valid(&self, session: &str, active: &[OpenFailure], passed: &[Passed]) -> bool {
        let mut held = BTreeSet::new();
        let valid = self
            .groups
            .iter()
            .all(|g| g.session == session && g.valid() && g.open.iter().all(|a| a.latest <= self.through && held.insert(a.key)));
        let live = active.iter().filter(|g| g.session == session).flat_map(|g| g.open.iter().map(|a| a.key)).collect::<BTreeSet<_>>();
        valid
            && !held.is_empty()
            && marker(&self.unit, "wu_", 16)
            && (0..=253402214399).contains(&self.through)
            && self.fixed.iter().all(|key| held.remove(key) && passed.iter().any(|p| p.session == session && p.key == *key))
            && held == live
    }
}

// The same transition applies whether a retry is still in the evidence
// window or already compacted. Re-failing before the digest keeps its GUID.
pub(crate) fn alert_keys(failed: &[CheckKey], passed: Vec<CheckKey>, fixed: &mut BTreeSet<CheckKey>) -> Vec<CheckKey> {
    fixed.extend(passed);
    failed.iter().copied().filter(|k| !fixed.remove(k)).collect()
}

// Boundary times date the briefing. Only completion times can order two
// executions when their callbacks were delivered in reverse order.
#[derive(Default)]
pub(crate) struct CheckSet {
    pub open: BTreeMap<CheckKey, Attempt>,
    pub passed: BTreeMap<CheckKey, Option<i64>>,
}

type Sessions = HashMap<String, CheckSet>;

#[derive(Default)]
pub(crate) struct CheckUpdate {
    pub opened: Vec<CheckKey>,
    pub fixed: Vec<CheckKey>,
    accepted: Vec<CheckKey>,
    // Historical cards still show a failure if its callback was delayed.
    observed_failures: Vec<CheckKey>,
}

impl CheckSet {
    pub fn update(&mut self, u: &WorkUnit) -> CheckUpdate {
        let mut update = CheckUpdate::default();
        for (key, outcome) in u.check_outcomes() {
            if outcome.test.status == TestStatus::Failed {
                update.observed_failures.push(key);
            }
            let open = self.open.get(&key);
            let prior = open.map(|a| a.ended_at).or_else(|| self.passed.get(&key).copied()).flatten();
            if open.is_some_and(|a| a.latest > u.end_at) || outcome.predates(prior) {
                continue;
            }
            match outcome.test.status {
                TestStatus::Failed => {
                    self.passed.remove(&key);
                    let retry = open.filter(|a| a.latest == u.end_at).map(|a| a.retry.unwrap_or(0).saturating_add(1));
                    let attempt = Attempt { key, latest: u.end_at, ended_at: outcome.ended_at, retry };
                    if self.open.insert(key, attempt).is_none() {
                        update.opened.push(key)
                    }
                }
                TestStatus::Passed => {
                    self.passed.insert(key, outcome.ended_at);
                    if self.open.remove(&key).is_some() {
                        update.fixed.push(key)
                    }
                }
                _ => continue,
            }
            update.accepted.push(key);
        }
        update
    }
}

impl CheckHistory {
    pub fn valid(&self) -> bool {
        let mut seen = BTreeSet::new();
        if self.passed.len() > 128
            || !self.passed.iter().all(|p| {
                marker(&p.session, "", 32)
                    && marker(&p.unit, "wu_", 16)
                    && p.head.as_ref().is_none_or(|h| marker(h, "", 40) || marker(h, "", 64))
                    && (0..=253402214399).contains(&p.at)
                    && p.ended_at.is_none_or(|at| (1..=p.at).contains(&at))
                    && seen.insert((&p.session, p.key))
            })
        {
            return false;
        }
        self.groups.iter().all(|g| g.valid() && g.open.iter().all(|a| seen.insert((&g.session, a.key))))
            && self.digests.iter().all(|(s, d)| d.valid(s, &self.groups, &self.passed))
    }

    pub fn absorb(&mut self, key: &str, u: &WorkUnit) {
        let mut sessions = self.sessions(std::iter::once(u));
        self.fold(key, u, true, &mut sessions);
    }

    // Replay keeps each live clock even when the bounded list of successful
    // checks has rotated. Seed from the archived prefix just once per replay.
    fn sessions<'a>(&self, units: impl Iterator<Item = &'a WorkUnit>) -> Sessions {
        let mut sessions = Sessions::new();
        for u in units {
            if !u.tests.is_empty() || !self.digests.is_empty() {
                sessions.entry(session_id(u)).or_default();
            }
        }
        if sessions.is_empty() {
            return sessions;
        }
        for group in &self.groups {
            if let Some(set) = sessions.get_mut(&group.session) {
                set.open.extend(group.open.iter().map(|a| (a.key, *a)));
            }
        }
        for p in &self.passed {
            if let Some(set) = sessions.get_mut(&p.session) {
                set.passed.insert(p.key, p.ended_at);
            }
        }
        sessions
    }

    fn fold(&mut self, key: &str, u: &WorkUnit, archive: bool, sessions: &mut Sessions) {
        if !eligible(u, key) {
            return;
        }
        let changes = &u.change_set;
        let head = changes.base_ref.as_ref().filter(|h| matches!(h.len(), 40 | 64) && h.bytes().all(|b| b.is_ascii_hexdigit()));
        for p in &mut self.passed {
            p.changed |= !changes.formatting_only && (!changes.files.is_empty() || head.is_some() && p.head.as_ref() != head);
        }
        if u.mode != WorkUnitMode::Control || (u.tests.is_empty() && self.digests.is_empty()) {
            return;
        }
        let session = session_id(u);
        if u.tests.is_empty() && !self.digests.contains_key(&session) {
            return;
        }
        let set = sessions.entry(session.clone()).or_default();
        let had_open = !set.open.is_empty();
        let CheckUpdate { opened: failed, fixed: passed, accepted, .. } = set.update(u);
        let cleared = self
            .passed
            .iter()
            .filter(|p| p.session == session && p.rechecked)
            .map(|p| p.key)
            .chain(passed.iter().copied())
            .collect::<BTreeSet<_>>();
        if archive && (!passed.is_empty() || self.digests.contains_key(&session)) {
            let digest = self.digests.entry(session.clone()).or_insert_with(|| Digest {
                through: u.end_at,
                unit: u.id.clone(),
                groups: self.groups.iter().filter(|g| g.session == session).cloned().collect(),
                fixed: BTreeSet::new(),
            });
            if !same_round(digest.through, u) {
                digest.settle()
            }
            digest.through = u.end_at;
            digest.unit.clone_from(&u.id);
            let new = alert_keys(&failed, passed, &mut digest.fixed);
            if !new.is_empty() {
                digest.groups.push(OpenFailure::new(&session, u, new, &cleared, set));
            }
            for attempt in digest.groups.iter_mut().flat_map(|g| &mut g.open) {
                if let Some(latest) = set.open.get(&attempt.key) {
                    *attempt = *latest
                }
            }
        }
        // The update visits a BTreeMap in key order.
        self.passed.retain(|p| p.session != session || accepted.binary_search(&p.key).is_err());
        for key in accepted {
            if let Some(&ended_at) = set.passed.get(&key) {
                self.passed.push(Passed {
                    session: session.clone(),
                    unit: u.id.clone(),
                    at: u.end_at,
                    ended_at,
                    key,
                    rechecked: cleared.contains(&key),
                    head: head.cloned(),
                    // A later clean inventory cannot certify the uncommitted
                    // contents (or missing snapshot) this execution observed.
                    changed: !changes.files.is_empty()
                        || head.is_none()
                        || changes.collection_error.is_some()
                        || changes.scope != ChangeScope::WorktreeAtTurnEnd,
                });
            }
        }
        // A closed key cannot outlive the bounded successful-check summary.
        for old in self.passed.drain(..self.passed.len().saturating_sub(128)) {
            if let Some(d) = self.digests.get_mut(&old.session)
                && d.fixed.remove(&old.key)
            {
                d.remove(|key| *key == old.key);
                if d.groups.is_empty() {
                    self.digests.remove(&old.session);
                }
            }
        }
        if had_open {
            for g in self.groups.iter_mut().filter(|g| g.session == session) {
                g.open.retain_mut(|a| match set.open.get(&a.key) {
                    Some(latest) => {
                        *a = *latest;
                        true
                    }
                    None => false,
                });
            }
            self.groups.retain(|g| !g.open.is_empty());
        }
        if !failed.is_empty() {
            self.groups.push(OpenFailure::new(&session, u, failed, &cleared, set));
        }
        if self
            .digests
            .get(&session)
            .is_some_and(|d| d.fixed.is_empty() && d.groups.iter().eq(self.groups.iter().filter(|g| g.session == session)))
        {
            self.digests.remove(&session);
        }
    }
}

impl store::CognitionSnapshot {
    /// Historical rows keep their original result even when later evidence
    /// closes the incident. A subsequent recurrence has its own row.
    pub(crate) fn rechecked(&self) -> BTreeSet<&str> {
        let mut sessions = self.project.checks.sessions(self.work_units.iter());
        let mut pending = BTreeMap::<_, Vec<&str>>::new();
        let mut done = BTreeSet::new();
        let mut units = self
            .work_units
            .iter()
            .filter(|u| u.mode == WorkUnitMode::Control && !u.tests.is_empty() && eligible(u, &self.project_key))
            .collect_vec();
        units.sort_by_key(|u| (u.end_at, u.start_at));
        for u in units {
            let session = session_id(u);
            let state = sessions.entry(session.clone()).or_default();
            let update = state.update(u);
            for key in update.fixed {
                pending.remove(&(session.clone(), key));
            }
            for key in update.observed_failures {
                done.insert(u.id.as_str());
                if state.open.contains_key(&key) {
                    pending.entry((session.clone(), key)).or_default().push(&u.id);
                }
            }
        }
        for id in pending.into_values().flatten() {
            done.remove(id);
        }
        done
    }

    pub(crate) fn unresolved(&self) -> CheckHistory {
        let mut result = self.project.checks.clone();
        result.digests.clear();
        let mut sessions = result.sessions(self.work_units.iter());
        for unit in self.work_units.iter().sorted_by_key(|u| (u.end_at, u.start_at)) {
            result.fold(&self.project_key, unit, false, &mut sessions);
        }
        result
    }
}
