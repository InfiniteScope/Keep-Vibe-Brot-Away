//! Split a single broad topic into distinct, evidence-backed checks for QQ.
//! Cards and QQ share the same closed wording. Only the desktop sees paths.
use super::*;

#[derive(Clone, PartialEq, Eq)]
pub(in crate::briefing) struct Question {
    mark: Mark,
    unit: String,
    topic: Option<Topic>,
    at: Time,
    learning: bool,
    focus: review::Focus,
    commits: usize,
}

pub(in crate::briefing) fn questions(snapshot: &CognitionSnapshot, recovered: &BTreeMap<String, review::Page>) -> Vec<Question> {
    let mut questions = vec![];
    let mut seen = BTreeSet::new();
    for (unit, at) in model::units(snapshot) {
        let Some(saved) = unit.change_set.complete_review() else { continue };
        let learning = unit.mode == WorkUnitMode::Learning;
        let mut add = |item: &review::Item, topic: Option<Topic>, commits: usize| {
            let Some(focus) = item.focus() else { return };
            if item.sources.is_empty() || !seen.insert((&unit.id, focus.question.clone())) {
                return;
            }
            // Bind a number to the exact source and presentation, not its rank
            // in today's sort. Local evidence only contributes to a digest.
            let key =
                serde_json::to_vec(&(&unit.id, &unit.change_set.base_ref, at, learning, commits, item.kind, &item.sources, &focus)).unwrap();
            let mark = Mark { brief_id: format!("focus-{}", short_id(key, 24)), revision: 1 };
            questions.push(Question { mark, unit: unit.id.clone(), topic, at, learning, focus, commits });
        };
        if let Some(batch) = review::committed_batch(unit) {
            for o in batch.checked().filter(|o| o.fresh) {
                add(&o.item, None, batch.range.as_ref().map_or(0, |r| r.count))
            }
        }
        if let Some(window) = review::CommitWindow::for_unit(unit) {
            let page = recovered.get(&unit.id).unwrap_or(&saved.page);
            if saved.legacy_recovery()
                && window.matches(page)
                && let Some(range) = &page.committed
            {
                for item in &page.items {
                    add(item, None, range.count)
                }
            }
        } else if saved.page.committed.is_none() {
            for (topic, item) in model::observations(unit) {
                add(item, Some(topic), 0)
            }
        }
    }
    questions
}

#[derive(Copy, Clone)]
pub(super) enum Row<'a> {
    Brief(&'a BriefItem),
    Probe(&'a Question),
}

impl Question {
    fn basis(&self) -> String {
        if self.commits > 0 {
            format!("这段时间内的 {} 次提交，无法据此判断作者。", self.commits)
        } else {
            "工作区差异，可能包含更早的修改。".into()
        }
    }
}

impl Row<'_> {
    fn rank(self) -> u8 {
        match self {
            Self::Probe(q) if !q.learning => q.focus.rank,
            Self::Brief(i) if i.verification == Verification::Failed && !i.rechecked || i.risk >= RiskLevel::P1 => 0,
            Self::Brief(i) if !i.learning => 30,
            _ => 40,
        }
    }

    pub(super) fn time(self) -> Time {
        match self {
            Self::Brief(i) => i.updated_at,
            Self::Probe(q) => q.at,
        }
    }

    pub(super) fn pending(self) -> bool {
        match self {
            Self::Brief(i) => i.pending(),
            Self::Probe(q) => !q.learning,
        }
    }

    pub(super) fn mark(self) -> Mark {
        match self {
            Self::Brief(i) => i.mark(),
            Self::Probe(q) => q.mark.clone(),
        }
    }

    pub(super) fn matches(self, mark: &Mark) -> bool {
        match self {
            Self::Brief(i) => mark.matches(i),
            Self::Probe(q) => &q.mark == mark,
        }
    }

    pub(super) fn title(self) -> String {
        match self {
            Self::Brief(i) if i.rechecked => format!("{}，已复查。", i.feed_reading().title),
            Self::Brief(i) => format!("{}，检查结果{}。", i.feed_reading().title, i.verification.labels().1),
            Self::Probe(q) => q.focus.question.clone(),
        }
    }

    // Conversation uses the identical closed projection as details. The
    // work-unit identifier is solely for the local evidence lookup.
    pub(super) fn evidence(self) -> Option<dialogue::Evidence> {
        Some(match self {
            Self::Brief(i) => {
                let r = i.feed_reading();
                dialogue::Evidence {
                    unit: i.source_refs.first()?.clone(),
                    failed: i.verification == Verification::Failed && !i.rechecked,
                    title: r.title,
                    fact: r.summary.replace(" / −", "，减少 "),
                    impact: r.impact.into(),
                    action: r.next_action,
                    basis: r.evidence_summary,
                    status: i.check_sentence().into(),
                }
            }
            Self::Probe(q) => dialogue::Evidence {
                unit: q.unit.clone(),
                failed: false,
                title: q.focus.question.clone(),
                fact: q.focus.fact.clone(),
                impact: q.focus.risk.clone(),
                action: q.focus.check.clone(),
                basis: q.basis(),
                status: "这是一项待验证的问题，无法仅凭差异判断实际结果。".into(),
            },
        })
    }

    pub(super) fn detail(self, preferences: &Preferences, number: usize) -> String {
        match self {
            Self::Brief(i) => render_detail(i, preferences, number),
            Self::Probe(q) => {
                let basis = q.basis();
                let f = &q.focus;
                format!(
                    "简报详情 #{number} · {}\n{}\n记录于 {}\n\n已知　{}\n\n风险　{}\n\n怎么判　{}\n\n依据　{basis}",
                    preferences.alias,
                    f.question,
                    local_time(q.at, preferences),
                    f.fact,
                    f.risk,
                    f.check
                )
            }
        }
    }
}

pub(super) fn rows(book: &Book) -> Vec<Row<'_>> {
    let visible = book.questions.iter().filter(|q| !q.learning || book.preferences.learning);
    let replaced = visible.clone().filter_map(|q| Some((&q.unit, q.topic?))).collect::<BTreeSet<_>>();
    let keep = |item: &&BriefItem| {
        item.verification != Verification::Unknown
            || item.risk >= RiskLevel::P1
            || item.source_refs.first().is_none_or(|id| !replaced.contains(&(id, item.category)))
    };
    book.visible().filter(keep).map(Row::Brief).chain(visible.map(Row::Probe)).collect()
}

pub(super) fn catalogue(rows: &[Row<'_>], zone: Option<Tz>, now: Time, recent: bool, pending: bool) -> Vec<Mark> {
    let today = model::day(now, zone);
    let mut list = rows.iter().copied().filter(|r| recent || (model::day(r.time(), zone) == today && (!pending || r.pending()))).collect_vec();
    if recent {
        list.sort_by_cached_key(|r| (Reverse(model::day(r.time(), zone)), r.rank(), Reverse(r.time())));
        list.truncate(10);
    } else {
        list.sort_by_key(|r| r.rank());
    }
    list.into_iter().map(Row::mark).collect()
}
