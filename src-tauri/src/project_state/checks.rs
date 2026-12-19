//! A checkpoint immediately before the rolling WorkUnit window. Replay the
//! remaining turns on top of it, so a late retry is still subject to the usual
//! quiet period. No file names, session IDs, commands, or excerpts are archived.
use crate::prelude::*;
use workunit::CheckKey;

records! { derive(Debug, PartialEq, Eq)
    pub(crate) struct OpenFailure {
        pub unit: String, pub at: i64, pub brief_id: String, pub session: String,
        pub original: Vec<CheckKey>, pub open: Vec<Attempt>,
    }

    #[derive(Copy)] pub(crate) struct Attempt {
        pub key: CheckKey, pub latest: i64,
    }

    #[derive(Default)] pub(crate) struct CheckHistory {
        pub groups: Vec<OpenFailure>, pub passed: Vec<Passed>,
    }

    pub(crate) struct Passed {
        pub session: String, pub unit: String, pub at: i64, pub key: CheckKey,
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

// Both the compacted history and a fresh briefing use this reducer. The last
// known failure wins over an older pass that arrived out of order.
#[derive(Default)]
pub(crate) struct CheckSet(pub BTreeMap<CheckKey, i64>);

impl CheckSet {
    pub fn update(&mut self, u: &WorkUnit) -> (Vec<CheckKey>, Vec<CheckKey>) {
        let (mut failed, mut passed) = (vec![], vec![]);
        for (key, t) in u.scoped_checks() {
            let prior = self.0.get(&key).copied();
            if prior.is_some_and(|at| at > u.end_at) {
                continue;
            }
            match t.status {
                TestStatus::Failed => {
                    if self.0.insert(key, u.end_at).is_none() {
                        failed.push(key)
                    }
                }
                TestStatus::Passed if self.0.remove(&key).is_some() => passed.push(key),
                _ => {}
            }
        }
        (failed, passed)
    }
}

impl CheckHistory {
    pub fn valid(&self) -> bool {
        let mut seen = BTreeSet::new();
        if self.passed.len() > 128
            || !self.passed.iter().all(|p| {
                marker(&p.session, "", 32)
                    && marker(&p.unit, "wu_", 16)
                    && (0..=253402214399).contains(&p.at)
                    && seen.insert((&p.session, p.key))
            })
        {
            return false;
        }
        self.groups.iter().all(|g| {
            marker(&g.unit, "wu_", 16)
                && marker(&g.brief_id, "brief-", 24)
                && marker(&g.session, "", 32)
                && (0..=253402214399).contains(&g.at)
                && !g.open.is_empty()
                && g.original.len() <= workunit::MAX_WORKUNIT_EVENTS
                && g.open
                    .iter()
                    .all(|a| g.original.contains(&a.key) && (g.at..=253402214399).contains(&a.latest) && seen.insert((&g.session, a.key)))
        })
    }

    pub fn absorb(&mut self, key: &str, u: &WorkUnit) {
        if u.tests.is_empty() || u.mode != WorkUnitMode::Control || !eligible(u, key) {
            return;
        }
        let session = session_id(u);
        let mut set = CheckSet::default();
        for group in self.groups.iter().filter(|g| g.session == session) {
            set.0.extend(group.open.iter().map(|a| (a.key, a.latest)));
        }
        let (failed, _) = set.update(u);
        for (key, test) in u.scoped_checks() {
            if !matches!(test.status, TestStatus::Passed | TestStatus::Failed) {
                continue;
            }
            self.passed.retain(|p| p.key != key || p.session != session);
            if test.status == TestStatus::Passed && !set.0.contains_key(&key) {
                self.passed.push(Passed { session: session.clone(), unit: u.id.clone(), at: u.end_at, key });
            }
        }
        self.passed.drain(..self.passed.len().saturating_sub(128));
        for g in self.groups.iter_mut().filter(|g| g.session == session) {
            g.open.retain_mut(|a| match set.0.get(&a.key) {
                Some(at) => {
                    a.latest = *at;
                    true
                }
                None => false,
            });
        }
        self.groups.retain(|g| !g.open.is_empty());
        if !failed.is_empty() {
            let open = failed.iter().map(|&key| Attempt { key, latest: u.end_at }).collect();
            self.groups.push(OpenFailure {
                unit: u.id.clone(),
                at: u.end_at,
                brief_id: crate::briefing::check_brief_id(u),
                session,
                original: failed,
                open,
            });
        }
    }
}

impl store::CognitionSnapshot {
    /// Historical rows keep their original result even when later evidence
    /// closes the incident. A subsequent recurrence has its own row.
    pub(crate) fn rechecked(&self) -> BTreeSet<&str> {
        let mut passed = BTreeSet::new();
        let mut done = BTreeSet::new();
        let mut units = self
            .work_units
            .iter()
            .filter(|u| u.mode == WorkUnitMode::Control && !u.tests.is_empty() && eligible(u, &self.project_key))
            .collect_vec();
        units.sort_by_key(|u| (u.end_at, u.start_at));
        for u in units.into_iter().rev() {
            let session = session_id(u);
            let checks = u.scoped_checks();
            let failed = checks.iter().filter(|(_, t)| t.status == TestStatus::Failed).map(|(key, _)| *key).collect_vec();
            if !failed.is_empty() && failed.iter().all(|k| passed.contains(&(session.clone(), *k))) {
                done.insert(u.id.as_str());
            }
            passed.extend(checks.iter().filter(|(_, t)| t.status == TestStatus::Passed).map(|(key, _)| (session.clone(), *key)));
        }
        done
    }

    pub(crate) fn unresolved(&self) -> CheckHistory {
        let mut result = self.project.checks.clone();
        for unit in self.work_units.iter().filter(|u| !u.tests.is_empty()).sorted_by_key(|u| (u.end_at, u.start_at)) {
            result.absorb(&self.project_key, unit);
        }
        result
    }
}
