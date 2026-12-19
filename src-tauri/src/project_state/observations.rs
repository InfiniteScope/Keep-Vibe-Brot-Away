//! Local drill-down. These strings have no route into a channel renderer.
use super::*;
use capability::Citation;
use review::{Batch, Focus, Start};

records! {view
    pub(super) struct Observation {
        pub id:String, pub title:String,pub detail:String,pub scope:String,
        pub at:i64, pub channel:String,pub evidence:Vec<Citation>,
    }
}

#[derive(Default)]
pub(super) struct ReviewLog {
    pub rows: Vec<Observation>,
    pub scenarios: Vec<Focus>,
    pub notices: BTreeSet<&'static str>,
    shown: BTreeSet<String>,
    omitted: usize,
}

fn scope(batch: &Batch, start: Option<&Start>) -> String {
    let prefix = |head: &str| head.chars().take(8).collect::<String>();
    if let Some(range) = &batch.range {
        let mode = if matches!(start, Some(Start::Observed { .. })) { "回合两端" } else { "按提交时间核对" };
        let base = batch.base.as_deref().map_or(String::new(), prefix);
        format!("{mode} · {base} → {} · {} 次提交", prefix(&range.head), range.count)
    } else {
        batch.base.as_deref().map_or("工作区初始快照".into(), |s| format!("工作区相对 {}", prefix(s)))
    }
}

fn display(item: &review::Item, fresh: bool, selected: bool, commit: bool) -> String {
    if !fresh {
        return "已见过相同依据，未重复发卡。".into();
    }
    if matches!(item.kind, review::Kind::Test | review::Kind::Interface) {
        return "声明供本机定位，不能代替执行结果。".into();
    }
    if !selected {
        return "未列入这轮卡片的六项摘要。可在本机核对来源。".into();
    }
    if commit {
        return "已核对提交树。手机不接收本机的路径和源码说明。".into();
    }
    "外部阅读需单独授权，仅采用允许展示的变化类别。".into()
}

impl ReviewLog {
    fn insert(&mut self, o: Observation) {
        if self.shown.insert(o.id.clone()) {
            if self.rows.len() < 256 { self.rows.push(o) } else { self.omitted += 1 }
        }
    }

    fn batch(&mut self, unit: &WorkUnit, r: &review::Review, batch: &Batch, current: Option<&capability::Inventory>) {
        let committed = batch.range.is_some();
        let scope = scope(batch, r.start.as_ref());
        let kind = if committed { "commit" } else { "workspace" };
        let mut known = BTreeSet::new();
        let valid = |p: &str| committed || unit.change_set.files.iter().any(|f| f.path == p);
        for o in batch.checked() {
            if !o.item.sources.iter().all(|s| valid(&s.path)) {
                continue;
            }
            let item = &o.item;
            known.extend(item.sources.iter().map(|s| s.path.as_str()));
            let focus = item.focus();
            // Retain the historical row even after a rollback. A current drill
            // needs all of its after-images in the current segment.
            let verified = current.is_some_and(|i| {
                item.sources.iter().all(|s| {
                    let observed = batch.files.iter().find(|f| f.path == s.path).and_then(|f| f.after.as_ref());
                    observed.is_some() && i.files.get(&s.path) == observed
                })
            });
            if verified
                && self.scenarios.len() < 12
                && let Some(f) = &focus
                && !self.scenarios.iter().any(|s| s.question == f.question)
            {
                self.scenarios.push(f.clone());
            }
            let detail = focus.map_or_else(|| format!("{} {}", item.impact, item.check), |f| format!("{} {}", f.fact, f.check));
            let evidence = item
                .sources
                .iter()
                .map(|s| Citation { kind: kind.into(), path: s.path.clone(), line: s.line, label: s.detail.clone() })
                .collect();
            let selected = r.page.committed.is_some() == committed && r.page.items.contains(item);
            self.insert(Observation {
                id: o.id.clone(),
                title: item.title.clone(),
                detail,
                scope: scope.clone(),
                at: unit.end_at,
                channel: display(item, o.fresh, selected, committed),
                evidence,
            });
        }
        let unclassified =
            batch.files.iter().filter(|p| valid(&p.path) && review::visible(&p.path) && !known.contains(p.path.as_str())).collect_vec();
        if !unclassified.is_empty() && !(!committed && unit.change_set.formatting_only) {
            let id = format!("files-{}", timeline::digest(&unclassified));
            let n = unclassified.len();
            let evidence = unclassified
                .iter()
                .map(|f| Citation {
                    kind: kind.into(),
                    path: f.path.clone(),
                    line: None,
                    label: if f.after.is_some() { "内容有变化".into() } else { "仅记录到路径".into() },
                })
                .collect();
            let first = unclassified[0].path.split('/').next().unwrap_or("项目");
            let title = if n == 1 { format!("{first} 有变化") } else { format!("{first} 等位置有 {n} 个文件变化") };
            self.insert(Observation {
                id,
                title,
                detail: "尚不能判断影响了哪些行为。请对照入口和调用方核对。".into(),
                scope,
                at: unit.end_at,
                channel: "只有文件线索，未据此生成手机提醒。".into(),
                evidence,
            });
        }
        if batch.total > batch.files.len() || batch.skipped > 0 || batch.files.iter().any(|f| f.after.is_none()) {
            self.notices.insert("部分文件只记录到路径或超出读取范围，未据此推断行为。");
        }
    }

    pub(super) fn recent(snapshot: &store::CognitionSnapshot) -> Self {
        let mut out = Self::default();
        for u in snapshot.work_units.iter().rev().filter(|u| checks::eligible(u, &snapshot.project_key) && u.mode == WorkUnitMode::Control) {
            let Some(r) = u.change_set.complete_review() else {
                if u.change_set.collection_error.is_some() {
                    out.notices.insert("有回合未能完整读取 Git，未据此判断功能变化。");
                }
                continue;
            };
            let note = match r.start.as_ref() {
                Some(Start::Late | Start::Missing) => Some("部分回合缺少及时的起点，只核对结束时可见的工作区或提交时间段。"),
                Some(Start::Shared) => Some("有多个回合共享工作区，无法区分修改归属。"),
                Some(Start::Disconnected) => Some("本轮开始之后曾切换连接，仅核对重新连接后的工作区。"),
                Some(Start::Moved | Start::Uncertain) => Some("提交位置中途变化或起点无法对齐，未归因到单次回合。"),
                Some(Start::Observed { dirty: true, .. }) => Some("回合开始前已有未提交的改动，工作区快照可能包含旧内容。"),
                _ => None,
            };
            if let Some(note) = note {
                out.notices.insert(note);
            }
            let t = &snapshot.project.timeline;
            let current = t.inventory.as_ref().filter(|_| !t.incomplete && t.unit_versions.contains_key(&u.id));
            if let Some(batch) = r.evidence.as_ref().filter(|b| b.range.is_none() && b.base == u.change_set.base_ref) {
                out.batch(u, r, batch, current);
            }
            if let Some(batch) = review::committed_batch(u) {
                out.batch(u, r, batch, current)
            }
            if r.legacy_recovery() && !r.page.items.is_empty() {
                out.notices.insert("旧回合只有当时的卡片，无法还原被裁剪的完整观察。");
            }
        }
        if out.omitted != 0 {
            out.notices.insert("近期观察只列出最近的 256 个不同对象。");
        }
        out.scenarios.sort_by_key(|s| s.rank);
        out
    }
}
