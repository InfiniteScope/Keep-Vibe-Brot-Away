//! The compacted prefix is immutable. Recent late arrivals are inserted in
//! event-time order, including a deterministic order for same-second turns.
use super::*;

records! { derive(Debug, PartialEq, Eq)
    pub(crate) struct Through {
        pub at: i64, pub start: i64, pub ids: BTreeSet<String>,
    }
}

fn position(u: &WorkUnit) -> (i64, i64) {
    (u.end_at, u.start_at)
}

impl Through {
    pub(super) fn valid(&self) -> bool {
        (0..=253402214399).contains(&self.at) && !self.ids.is_empty() && self.ids.iter().all(|id| checks::marker(id, "wu_", 16))
    }

    fn covers(&self, u: &WorkUnit) -> bool {
        let last = (self.at, self.start);
        position(u) < last || (position(u) == last && self.ids.contains(&u.id))
    }
}

impl ProjectState {
    pub fn from_window(key: &str, units: &[WorkUnit]) -> Self {
        let mut state = Self::new(key, units.len() as u64);
        // A pre-timeline snapshot may already have validated observations.
        // Rebuild from that evidence only, without inspecting today's files.
        let mut window = units.iter().enumerate().filter(|(_, u)| checks::eligible(u, key)).collect::<Vec<_>>();
        window.sort_by_key(|(_, u)| position(u));
        state.covered_since = window.first().map(|(_, u)| u.end_at);
        state.timeline.updated = window.last().map_or(0, |(_, u)| u.end_at);
        for (index, unit) in window {
            state.timeline.observe(unit, index as u64 + 1);
        }
        state
    }

    pub fn retire(&mut self, u: &WorkUnit) {
        if !checks::eligible(u, &self.key) || self.cursor.as_ref().is_some_and(|c| c.covers(u)) {
            return;
        }
        self.checks.absorb(&self.key, u);
        self.timeline.unit_versions.remove(&u.id);
        if let Some(c) = &mut self.cursor
            && (c.at, c.start) == position(u)
        {
            c.ids.insert(u.id.clone());
        } else {
            self.cursor = Some(Through { at: u.end_at, start: u.start_at, ids: BTreeSet::from([u.id.clone()]) });
        }
    }
}

impl ProjectLive {
    pub(crate) fn record(&mut self, unit: &WorkUnit, findings: &[Insight]) -> bool {
        let key = if self.project.key.is_empty() { unit.project_id.trim_start_matches("proj_") } else { &self.project.key };
        if !checks::eligible(unit, key)
            || self.project.cursor.as_ref().is_some_and(|c| c.covers(unit))
            || self.work_units.iter().any(|u| u.id == unit.id)
            || self.project.checks.groups.iter().any(|g| g.unit == unit.id)
        {
            return false;
        }
        self.project.key = key.to_owned();
        self.project.covered_since = Some(self.project.covered_since.map_or(unit.end_at, |t| t.min(unit.end_at)));
        self.project.revision = self.project.revision.saturating_add(1);
        self.project.timeline.observe(unit, self.project.revision);
        let index = self.work_units.partition_point(|u| position(u) <= position(unit));
        self.work_units.insert(index, unit.clone());
        while self.work_units.len() > workunit::WORKUNIT_KEEP {
            self.project.retire(&self.work_units.pop_front().unwrap());
        }
        for i in findings {
            when!(!self.insights.iter().any(|old| old.id == i.id) => push_recent(&mut self.insights, i.clone(), crate::insight::INSIGHT_KEEP));
        }
        true
    }

    pub(crate) fn snapshot(&self, key: &str) -> store::CognitionSnapshot {
        let units = self.work_units.clone().into();
        let insights = self.insights.clone().into();
        if self.project.key.is_empty() {
            return store::CognitionSnapshot::new(key, units, insights);
        }
        // The project already tracks this window. Replaying every proof at
        // every read would also reintroduce risks from previous segments.
        let mut snapshot = store::CognitionSnapshot::new(key, Vec::new(), insights);
        snapshot.work_units = units;
        snapshot.project = self.project.clone();
        snapshot
    }
}
