//! A reading position stores comparable state, independent of the raw turn
//! window. Daily samples and an explicit acknowledgement serve different reads.
use super::*;
use capability::{Capability, Inventory};
use decisions::{Decision, Kind};

records! { derive(Debug,PartialEq,Eq)
    #[derive(Default)] pub(crate) struct Timeline {
        pub inventory:Option<Inventory>, pub segment:u64, pub updated:i64, pub incomplete:bool,
        pub decisions:Vec<Decision>, pub acknowledged:Option<Checkpoint>, pub acknowledged_at:Option<i64>,
        pub daily:VecDeque<Checkpoint>, pub risks:BTreeMap<String,Risk>,
        pub unit_versions:BTreeMap<String,u64>,
        #[serde(default)] pub expired_accepts:BTreeSet<String>,
    }

    #[derive(Default)] pub(crate) struct Checkpoint {
        pub version:u64, pub at:i64, pub segment:u64, pub partial:bool,
        pub capabilities:BTreeMap<String,Summary>,pub files:BTreeMap<String,String>,
        pub pending:BTreeMap<String,Pending>, pub decisions:BTreeSet<String>,
        // None is an old or unobserved baseline, not a project with no routes.
        #[serde(default, skip_serializing_if="Option::is_none")]
        pub context:Option<relationships::Baseline>,
    }

    pub(crate) struct Pending {
        pub title:String,pub basis:String,pub accepted:bool,pub checks:Vec<(String,i64)>,
    }

    pub(crate) struct Summary {
        pub name:String, pub digest:String, pub facets:BTreeMap<String,String>,
        // Older checkpoints recorded only the digest. Absence must not be
        // interpreted as an empty input, output or boundary in that version.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub workflow:Option<Workflow>,
    }

    pub(crate) struct Workflow {
        pub input:String, pub output:String, pub boundary:String,
    }

    pub(crate) struct Risk {
        pub id:String, pub at:i64, pub kind:review::Kind, pub path:String,
        pub before:String,pub after:String,
    }
}

pub(super) fn digest(value: impl Serialize) -> String {
    short_id(serde_json::to_vec(&value).expect("comparable state serializes"), 32)
}

impl Inventory {
    /// Use semantic fields and source contents. Shifting the citation on
    /// screen, changing channels or translating labels is not a new proof.
    pub(super) fn summarize(&self, cap: &Capability) -> Summary {
        let sources = cap.evidence.iter().map(|c| (&c.kind, &c.path, self.files.get(&c.path))).collect::<BTreeSet<_>>();
        let sig = digest((&cap.id, &cap.input, &cap.output, &cap.boundary, &cap.facets, &cap.dependencies, sources));
        let workflow = cap.id.starts_with("flow-").then(|| Workflow {
            input: cap.input.clone(),
            output: cap.output.clone(),
            boundary: cap.boundary.clone(),
        });
        Summary { name: cap.name.clone(), digest: sig, facets: cap.facets.clone(), workflow }
    }
}

impl Timeline {
    pub(crate) fn valid(&self, version: u64) -> bool {
        let valid_point = |c: &Checkpoint| {
            c.version <= version
                && c.segment <= self.segment
                && c.at >= 0
                && c.at <= 253402214399
                && c.files.keys().all(|p| review::visible(p))
                && c.context.as_ref().is_none_or(relationships::valid)
        };
        self.acknowledged.as_ref().is_none_or(valid_point)
            && self.acknowledged.is_some() == self.acknowledged_at.is_some()
            && self.daily.len() <= 32
            && self.daily.iter().all(valid_point)
            && self.daily.iter().tuple_windows().all(|(a, b)| a.at < b.at && a.version <= b.version)
            && self.unit_versions.values().all(|v| *v <= version)
            && self.expired_accepts.is_subset(&self.decisions.iter().filter(|d| d.entry.kind == Kind::Accept).map(|d| d.id.clone()).collect())
            && self.risks.iter().all(|(id, r)| r.id == *id && review::visible(&r.path))
            && self.inventory.as_ref().is_none_or(|i| {
                i.context_valid()
                    && i.capabilities.iter().all(|(id, c)| id == &c.id && c.evidence.iter().all(|e| review::visible(&e.path)))
                    && i.files.keys().all(|p| review::visible(p))
            })
            && decisions::valid_history(&self.decisions, version)
    }

    pub(super) fn effective(&self) -> BTreeMap<String, Capability> {
        let Some(inventory) = &self.inventory else { return BTreeMap::new() };
        let mut caps = inventory.capabilities.clone();
        for d in self.active().filter(|d| d.entry.kind == Kind::Merge && d.segment == self.segment) {
            let (Some(keep), Some(other)) = (&d.entry.capability_id, &d.entry.subject) else { continue };
            if !caps.contains_key(keep) {
                continue;
            }
            let Some(extra) = caps.remove(other) else { continue };
            if let Some(target) = caps.get_mut(keep) {
                for c in extra.evidence {
                    if !target.evidence.contains(&c) {
                        target.evidence.push(c)
                    }
                }
                for dep in extra.dependencies {
                    if !target.dependencies.contains(&dep) {
                        target.dependencies.push(dep)
                    }
                }
                for (k, v) in extra.facets {
                    target.facets.insert(format!("{other}/{k}"), v);
                }
                target.facets.insert(format!("alias/{other}"), format!("已关联「{}」的依据。", extra.name));
            }
        }
        caps
    }

    pub(super) fn summaries_for(&self, caps: &BTreeMap<String, Capability>) -> BTreeMap<String, Summary> {
        let Some(i) = &self.inventory else { return BTreeMap::new() };
        caps.iter().map(|(id, cap)| (id.clone(), i.summarize(cap))).collect()
    }

    /// A local source observation can raise a question. Only the exact
    /// before-image proves a reversal of the observed change.
    pub(crate) fn observe(&mut self, unit: &WorkUnit, version: u64) {
        self.unit_versions.insert(unit.id.clone(), version);
        if unit.mode != WorkUnitMode::Control {
            return;
        }
        let Some(r) = unit.change_set.complete_review() else { return };
        for batch in review::committed_batch(unit).into_iter().chain(r.evidence.as_ref()) {
            for o in batch.checked() {
                let kind = o.item.kind;
                if !matches!(kind, review::Kind::RecipientRecheck | review::Kind::SkippedTests | review::Kind::TypeGate | review::Kind::Publish)
                {
                    continue;
                }
                let Some(source) = o.item.sources.first() else { continue };
                let Some(p) = batch.files.iter().find(|p| p.path == source.path) else { continue };
                let (Some(before), Some(after)) = (&p.before, &p.after) else { continue };
                let key = o.id.clone();
                if self.risks.get(&key).is_some_and(|r| r.at > unit.end_at || r.after == *after) {
                    continue;
                }
                self.risks.insert(
                    key.clone(),
                    Risk { id: key, at: unit.end_at, kind, path: p.path.clone(), before: before.clone(), after: after.clone() },
                );
            }
        }
    }

    pub(super) fn adopt(&mut self, inventory: Inventory, continuous: bool) -> bool {
        let count = self.risks.len();
        if continuous {
            // Late evidence may refer to a change that the latest recorded
            // inventory already shows has been reversed.
            self.risks.retain(|_, r| inventory.files.get(&r.path) != Some(&r.before));
        }
        if self.inventory.as_ref() == Some(&inventory) && !self.incomplete {
            return self.risks.len() != count;
        }
        if !continuous && self.inventory.is_some() {
            self.segment = self.segment.saturating_add(1);
            self.risks.clear();
            self.unit_versions.clear();
        }
        self.inventory = Some(inventory);
        self.incomplete = false;
        true
    }

    pub(super) fn sample(&mut self, point: Checkpoint) {
        let day = point.at.div_euclid(86_400);
        if self.daily.back().is_some_and(|last| last.at > point.at) {
            return;
        }
        if self.daily.back().is_some_and(|last| last.at.div_euclid(86_400) == day) {
            self.daily.pop_back();
        }
        push_recent(&mut self.daily, point, 32);
    }

    pub(super) fn month(&self, now: i64) -> (Option<&Checkpoint>, bool) {
        let cutoff = now.saturating_sub(30 * 86_400);
        // An older branch or a wall-clock rollback can leave unusable points
        // in the daily ring. Neither should hide this segment's own history.
        let mut samples = self.daily.iter().filter(|p| p.segment == self.segment && p.at <= now);
        match samples.clone().rfind(|p| p.at <= cutoff) {
            Some(point) if cutoff - point.at < 86_400 => (Some(point), true),
            _ => (samples.find(|p| p.at >= cutoff), false),
        }
    }
}

impl store::CognitionSnapshot {
    pub(super) fn point(&self, at: i64) -> Checkpoint {
        let t = &self.project.timeline;
        let caps = t.effective();
        let summaries = t.summaries_for(&caps);
        let issues = self.issues_for(&self.unresolved(), &caps, &summaries);
        self.point_for(at, summaries, &issues)
    }

    pub(super) fn point_for(&self, at: i64, capabilities: BTreeMap<String, Summary>, issues: &[verification::Issue]) -> Checkpoint {
        let t = &self.project.timeline;
        let i = t.inventory.as_ref();
        let pending = issues
            .iter()
            .map(|p| (p.id.clone(), Pending { title: p.title.clone(), basis: p.basis.clone(), accepted: p.accepted, checks: p.checks.clone() }))
            .collect();
        Checkpoint {
            version: self.project.revision,
            at,
            segment: t.segment,
            partial: t.incomplete || i.is_none_or(|v| v.omitted > 0),
            capabilities,
            files: i.map(|v| v.files.clone()).unwrap_or_default(),
            pending,
            context: i.map(|v| relationships::summarize(&v.context)),
            decisions: t.active().map(|d| d.id.clone()).collect(),
        }
    }

    pub(crate) fn changed(&mut self, at: i64) {
        self.project.timeline.updated = at;
        let mut mark = self.point(at);
        // Consent applies to one uninterrupted occurrence. A risk disappearing
        // and later returning with an identical fingerprint is a new occurrence.
        let t = &mut self.project.timeline;
        for d in &t.decisions {
            if d.entry.kind == Kind::Accept
                && mark.decisions.contains(&d.id)
                && d.entry
                    .subject
                    .as_ref()
                    .and_then(|key| mark.pending.get(key))
                    .is_none_or(|risk| !risk.accepted || Some(&risk.basis) != d.basis.as_ref())
            {
                t.expired_accepts.insert(d.id.clone());
                mark.decisions.remove(&d.id);
            }
        }
        t.sample(mark);
    }

    /// A successful read on another day is a real observation even if it
    /// leaves the evidence version and the user's reading position unchanged.
    pub(super) fn sample_read(&mut self, at: i64) -> bool {
        let t = &self.project.timeline;
        if t.incomplete || t.inventory.is_none() || t.daily.back().is_some_and(|p| p.at.div_euclid(86_400) >= at.div_euclid(86_400)) {
            return false;
        }
        let point = self.point(at);
        self.project.timeline.sample(point);
        true
    }
}
