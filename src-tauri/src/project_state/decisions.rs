//! Decisions are explicit, local statements. They never change a command
//! result, feed grant, card read state or acknowledgement.
use super::*;
use timeline::{Summary, Timeline, digest};

records! { derive(Debug,PartialEq,Eq)
    #[derive(Copy)] pub(crate) enum Kind { Goal, Constraint, Decision, Accept, Link, Merge, Withdraw }

    #[serde(deny_unknown_fields)]
    pub(crate) struct Entry {
        pub kind: Kind, pub text:String, pub reason:String, pub cost:String,
        pub capability_id:Option<String>,pub subject:Option<String>,pub supersedes:Option<String>,
    }
    pub(crate) struct Decision {
        pub id:String, pub entry:Entry, pub at:i64, pub version:u64,
        // Immutable reference to the coverage segment and scope at confirmation.
        pub segment:u64,pub basis:Option<String>,
    }
}

fn bounded(s: &str, max: usize) -> bool {
    s.chars().count() <= max && !s.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\r'))
}

impl Entry {
    fn valid(&self) -> bool {
        use Kind::*;
        bounded(&self.text, 300)
            && bounded(&self.reason, 300)
            && bounded(&self.cost, 200)
            && [&self.capability_id, &self.subject, &self.supersedes].into_iter().flatten().all(|s| !s.is_empty() && bounded(s, 128))
            && (!self.reason.trim().is_empty() || matches!(self.kind, Goal | Constraint))
            && match self.kind {
                Goal | Constraint | Decision => self.subject.is_none() && !self.text.trim().is_empty(),
                Link | Merge => self.capability_id.is_some() && self.subject.is_some() && self.subject != self.capability_id,
                Accept => self.subject.is_some(),
                Withdraw => self.supersedes.is_some() && self.subject.is_none() && self.capability_id.is_none(),
            }
    }
}

pub(super) fn valid_history(history: &[Decision], version: u64) -> bool {
    let mut active = BTreeMap::new();
    let mut prev = 0;
    let mut ids = BTreeSet::new();
    for d in history {
        if !d.entry.valid()
            || !checks::marker(&d.id, "decision-", 24)
            || !ids.insert(&d.id)
            || d.version <= prev
            || d.version > version
            || !(0..=253402214399).contains(&d.at)
            || d.basis.as_ref().is_some_and(|b| !checks::marker(b, "", 32))
        {
            return false;
        }
        if let Some(id) = &d.entry.supersedes
            && active.remove(id).is_none_or(|kind| d.entry.kind != Kind::Withdraw && d.entry.kind != kind)
        {
            return false;
        }
        if d.entry.kind != Kind::Withdraw {
            active.insert(&d.id, d.entry.kind);
        }
        prev = d.version;
    }
    true
}

impl Timeline {
    pub(super) fn active(&self) -> impl DoubleEndedIterator<Item = &Decision> {
        let replaced = self.decisions.iter().filter_map(|d| d.entry.supersedes.as_ref()).collect::<BTreeSet<_>>();
        self.decisions
            .iter()
            .filter(move |d| d.entry.kind != Kind::Withdraw && !replaced.contains(&d.id) && !self.expired_accepts.contains(&d.id))
    }

    pub(super) fn basis(entry: &Entry, caps: &BTreeMap<String, Summary>) -> Option<String> {
        match entry.capability_id.as_ref() {
            Some(id) => caps.get(id).map(|c| c.digest.clone()),
            None if entry.kind == Kind::Constraint => {
                // Global constraints follow the documented behavior, not
                // every edit to an implementation or citation in that file.
                let facets = caps.iter().map(|(id, cap)| (id, &cap.facets)).collect_vec();
                let flows = caps.iter().filter_map(|(id, cap)| Some((id, cap.workflow.as_ref()?))).collect_vec();
                Some(if flows.is_empty() { digest(facets) } else { digest((facets, flows)) })
            }
            _ => None,
        }
    }

    /// A changed premise needs a new judgement. Never infer a violation.
    pub(super) fn premise_changed(&self, d: &Decision, caps: &BTreeMap<String, Summary>) -> bool {
        let t = self;
        if d.segment != t.segment {
            return true;
        }
        match d.entry.kind {
            Kind::Merge => {
                t.inventory.as_ref().is_none_or(|v| {
                    [&d.entry.capability_id, &d.entry.subject].iter().any(|id| id.as_ref().is_none_or(|k| !v.capabilities.contains_key(k)))
                }) || t.incomplete
            }
            Kind::Accept => false, // compared with the current risk in the projection
            _ => {
                Self::basis(&d.entry, caps) != d.basis
                    || ((d.entry.capability_id.is_some() || d.entry.kind == Kind::Constraint) && t.incomplete)
            }
        }
    }
}

impl store::CognitionSnapshot {
    pub(super) fn decide(&mut self, mut entry: Entry, at: i64) -> Result<(), &'static str> {
        use Kind::*;
        entry.text = entry.text.trim().into();
        entry.reason = entry.reason.trim().into();
        entry.cost = entry.cost.trim().into();
        reject_if!(!entry.valid(), "请填写内容或理由，并检查字数和适用范围。");
        let t = &self.project.timeline;
        let caps = t.effective();
        if let Some(id) = &entry.capability_id {
            reject_if!(!caps.contains_key(id), "这项能力已变化，请刷新后重新选择。");
        }
        if let Some(id) = &entry.supersedes {
            let old = t
                .active()
                .find(|d| d.id == *id && (entry.kind == Withdraw || d.entry.kind == entry.kind))
                .ok_or("原记录已更新，请刷新后再试。")?;
            if entry.kind == Withdraw {
                entry.text = format!("撤回第 {} 版的记录「{}」", old.version, truncate_chars(&old.entry.text, 238));
            } else if entry.kind == Accept {
                reject_if!(old.entry.subject != entry.subject, "请核对要接受的具体风险。");
            }
        }
        let mut basis = Timeline::basis(&entry, &t.summaries_for(&caps));
        if let Some(id) = entry.subject.as_ref() {
            match entry.kind {
                Accept => {
                    let issue = self.issues().into_iter().find(|i| i.id == *id && !i.accepted).ok_or("这项风险已处理或发生变化。")?;
                    entry.text = format!("接受风险 · {}", truncate_chars(&issue.title, 240));
                    basis = Some(issue.basis);
                    if let Some(previous) = t.active().rev().find(|d| d.entry.kind == Accept && d.entry.subject.as_ref() == Some(id)) {
                        entry.supersedes = Some(previous.id.clone());
                    }
                }
                Link => {
                    let pass = self.passes().into_iter().find(|p| p.id == *id && !p.stale).ok_or("这次通过记录已过期，请重新核对。")?;
                    let previous = t.active().rev().find(|d| {
                        d.entry.kind == Link
                            && d.entry.capability_id == entry.capability_id
                            && d.entry.subject.as_ref().is_some_and(|s| pass.same_scope(s))
                    });
                    reject_if!(
                        entry.supersedes.as_ref().is_some_and(|id| previous.is_none_or(|p| p.id != *id)),
                        "请重新选择同一能力和执行范围的依据。"
                    );
                    if let Some(old) = previous {
                        reject_if!(
                            old.entry.subject == entry.subject
                                && old.basis == basis
                                && old.segment == t.segment
                                && old.entry.reason == entry.reason
                                && old.entry.cost == entry.cost,
                            "这项记录已经保存。"
                        );
                        entry.supersedes = Some(old.id.clone());
                    }
                    entry.text = format!("关联检查 · {}", pass.label);
                }
                Merge => {
                    let other = caps.get(id).ok_or("找不到需要合并的能力。")?;
                    let target = &caps[entry.capability_id.as_ref().unwrap()];
                    entry.text = format!("将「{}」的线索关联到「{}」", truncate_chars(&other.name, 100), truncate_chars(&target.name, 100));
                }
                _ => return Err("这类记录不能关联该对象。"),
            }
        }
        reject_if!(t.active().any(|d| d.entry == entry && d.basis == basis && d.segment == t.segment), "这项记录已经保存。");
        let version = self.project.revision.checked_add(1).ok_or("本地记录版本已达上限。")?;
        let id = format!("decision-{}", short_id(format!("{}:{version}", self.project_key), 24));
        let d = self::Decision { id, at, entry, version, segment: t.segment, basis };
        self.project.timeline.decisions.push(d);
        self.project.revision = version;
        self.changed(at);
        Ok(())
    }
}
