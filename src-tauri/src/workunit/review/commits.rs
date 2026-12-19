//! A clean end-of-turn snapshot can have a new HEAD. Read only the short,
//! linear interval ending at that recorded object. Never attribute a commit
//! to a session, run Git hooks, or mix committed blobs into worktree stats.
use super::*;
use crate::{codex, workunit::git};

records! { derive(Debug, PartialEq, Eq)
    pub struct Range { pub head: String, pub count: usize, pub at: i64 }
}

#[derive(Debug)]
pub(crate) struct CommitWindow {
    pub id: String,
    pub head: String,
    pub start: i64,
    pub end: i64,
}

pub(super) fn oid(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Review {
    pub(crate) fn legacy_recovery(&self) -> bool {
        self.start.is_none() && self.evidence.is_none() && self.committed.is_none()
    }
}

impl CommitWindow {
    pub(crate) fn for_unit(unit: &WorkUnit) -> Option<Self> {
        unit.change_set.files.is_empty().then(|| Self::at_end(unit))?
    }

    pub(super) fn at_end(unit: &WorkUnit) -> Option<Self> {
        let changes = &unit.change_set;
        changes.complete_review()?;
        let head = changes.base_ref.as_ref()?;
        let (start, end) = (unit.start_at, unit.end_at);
        let eligible = unit.agent == codex::EMITTER
            && unit.mode == WorkUnitMode::Control
            && (!changes.formatting_only || !changes.files.is_empty())
            && changes.head_ref.is_none()
            && oid(head)
            && start > 0
            && end >= start
            && end - start <= 86400;
        eligible.then(|| Self { id: unit.id.clone(), head: head.clone(), start, end })
    }

    pub(crate) fn matches(&self, page: &Page) -> bool {
        page.committed.as_ref().is_some_and(|r| r.head == self.head && (1..=8).contains(&r.count) && (self.start..=self.end).contains(&r.at))
    }

    // A root, merge, reversed clock or truncated interval is ambiguous.
    fn bounds<'a>(&self, log: &'a str) -> Option<(&'a str, Range)> {
        let (mut count, mut expected, mut at, mut latest) = (0, self.head.as_str(), self.end, None);
        for line in log.lines() {
            let (parents, stamp) = line.rsplit_once(' ')?;
            let stamp = stamp.parse::<i64>().ok()?;
            let mut ids = parents.split_whitespace();
            let id = ids.next()?;
            return_if!(id != expected || stamp > at, None);
            if stamp < self.start {
                let range = Range { head: self.head.clone(), count, at: latest? };
                return Some((id, range));
            }
            let parent = ids.next()?;
            return_if!(ids.next().is_some() || !oid(parent) || parent.len() != self.head.len() || count == 8, None);
            latest.get_or_insert(stamp);
            (expected, at) = (parent, stamp);
            count += 1;
        }
        None
    }
}

pub(crate) async fn committed(project: &str, window: &CommitWindow) -> Option<Page> {
    let (page, _) = inspect_range(project, window, None).await?;
    (!page.items.is_empty()).then_some(page)
}

pub(super) async fn inspect_range(project: &str, window: &CommitWindow, expected: Option<&str>) -> Option<(Page, Batch)> {
    return_if!(!oid(&window.head), None);
    codex::validate_project(project).ok()?;
    let root = git::bounded(project, &["rev-parse", "--show-toplevel"], &[], 4096, 3).await?;
    return_if!(!codex::same_root(std::str::from_utf8(&root).ok()?.trim_end_matches(['\r', '\n']), project), None);
    git::bounded(project, &["merge-base", "--is-ancestor", &window.head, "HEAD"], &[], 128, 3).await?;
    let args = ["log", "--no-show-signature", "--first-parent", "-n", "9", "--format=%H %P %ct", &window.head, "--"];
    let log = git::bounded(project, &args, &[], 4096, 3).await?;
    let (base, range) = window.bounds(std::str::from_utf8(&log).ok()?)?;
    return_if!(expected.is_some_and(|head| head != base), None);
    let args = ["diff", "--numstat", "--no-textconv", "--no-ext-diff", "--no-renames", base, &window.head, "--"];
    let diff = git::bounded(project, &args, &[], 256 * 1024, 3).await?;
    std::str::from_utf8(&diff).ok()?;
    let mut by_path = BTreeMap::new();
    git::merge_numstat(&mut by_path, &diff);
    let changes = ChangeSet {
        files: by_path.into_values().collect(),
        base_ref: Some(base.into()),
        head_ref: Some(window.head.clone()),
        ..Default::default()
    };
    let files = files::history(project, &changes).await?;
    let mut batch = analyze(&changes, files, None).await?;
    batch.range = Some(range);
    Some((batch.page(&changes, None, false).page, batch))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commit_interval_must_close_at_an_older_parent_and_never_span_a_merge() {
        let (h, p, b) = ("c".repeat(40), "b".repeat(40), "a".repeat(40));
        let w = CommitWindow { id: "unit".into(), head: h.clone(), start: 100, end: 110 };
        let log = format!("{h} {p} 110\n{p} {b} 100\n{b} 99\n");
        let (base, r) = w.bounds(&log).unwrap();
        assert_eq!((base, r.count, r.at), (b.as_str(), 2, 110));
        for bad in [
            log.replace("110", "111"),
            log.replace("100", "112"),
            log.replace("99", "100"),
            log.replace(&h, &b),
            log.replace(" 110", &format!(" {b} 110")),
            format!("{h} {p} 98\n{p} 90\n"),
            format!("{h} {p} 110\n"),
            format!("{h} --ignore 110\n--ignore 99"),
        ] {
            assert!(w.bounds(&bad).is_none());
        }
    }
}
