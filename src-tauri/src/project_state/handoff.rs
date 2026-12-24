//! Compare evidence at two recorded positions. Never count an intermediate
//! edit as a net change if the original state was restored.
use super::*;
use capability::{Capability, Citation};
use decisions::Kind;
use observations::ReviewLog;
use timeline::{Checkpoint, Summary};

mod reading;

records! { derive(Debug,PartialEq,Eq)
    #[derive(Copy)] pub(crate) enum Period { Checkpoint, Month }
}
records! {view
    #[derive(Debug)] struct Change {
        kind:&'static str, title:String, detail:String, evidence:Vec<Citation>,
    }
}
struct Comparison<'a> {
    label: String,
    base: Option<&'a Checkpoint>,
    complete: bool,
}

fn workflow_difference(old: &Summary, new: &Summary) -> Option<String> {
    let (a, b) = (old.workflow.as_ref()?, new.workflow.as_ref()?);
    if old.facets.contains_key("conflict") || new.facets.contains_key("conflict") {
        return None;
    }
    let mut notes = Vec::new();
    let empty = String::new();
    for (field, before, after) in [
        ("预期结果", &a.output, &b.output),
        ("适用限制", &a.boundary, &b.boundary),
        ("输入", &a.input, &b.input),
        ("触发操作", old.facets.get("trigger").unwrap_or(&empty), new.facets.get("trigger").unwrap_or(&empty)),
    ] {
        let trim = |s: &String| s.trim().trim_end_matches(['。', '.']).to_owned();
        let (before, after) = (trim(before), trim(after));
        if before == after {
            continue;
        }
        notes.push(if before.is_empty() {
            format!("本次读到{field}为「{after}」")
        } else if after.is_empty() {
            format!("本次未再读到原{field}「{before}」")
        } else {
            format!("{field}从「{before}」变为「{after}」")
        });
    }
    (!notes.is_empty()).then(|| format!("文档中{}。", notes.join("。")))
}

fn difference(old: &Summary, new: &Summary) -> String {
    if new.facets.contains_key("conflict") {
        return "这项操作的结果有不同说法，请对照两处文档和实际记录。".into();
    }
    if old.facets.contains_key("conflict") {
        return "本次没有再读到相互矛盾的说明。仍需用实际结果核对。".into();
    }
    if old.workflow.is_none() && new.workflow.is_some() {
        return "上次记录未保留这项操作的输入、结果和限制，无法还原具体差异。请核对现行说明。".into();
    }
    let mut notes = vec![];
    for (key, text) in &new.facets {
        if old.facets.get(key) != Some(text) {
            notes.push(format!("现在可定位到「{text}」"));
        }
    }
    for (key, text) in &old.facets {
        if !new.facets.contains_key(key) {
            notes.push(format!("本次未再定位到「{text}」"));
        }
    }
    if notes.is_empty() {
        return "相关文件或入口有变化。需核对实际影响，不能仅凭文件变化认定功能已改变。".into();
    }
    notes.join("。") + "。"
}

impl store::CognitionSnapshot {
    fn comparison(&self, period: Period, now: i64) -> Comparison<'_> {
        let t = &self.project.timeline;
        let (prior, covered) = match period {
            Period::Checkpoint => (t.acknowledged.as_ref(), true),
            Period::Month => t.month(now),
        };
        let Some(base) = prior else {
            let label = match period {
                Period::Checkpoint => "还没有已读版本。本次先看现状，标记已读后即可对比后续变化。",
                Period::Month => "近 30 天缺少可比较的记录，本次只列现状。",
            };
            return Comparison { label: label.into(), base: None, complete: false };
        };
        if base.segment != t.segment {
            return Comparison {
                label: "分支或提交历史不连续，本次只列现状。标记已读后，将从当前版本开始比较。".into(),
                base: None,
                complete: false,
            };
        }
        let partial = base.partial || t.incomplete || t.inventory.as_ref().is_none_or(|i| i.omitted != 0);
        let label = if !covered {
            "不足 30 天，按最早可用样本比较。".into()
        } else if partial {
            format!("对比第 {} 版，仅覆盖能核对的证据。", base.version)
        } else {
            format!("对比第 {} 版至第 {} 版。", base.version, self.project.revision)
        };
        Comparison { label, base: Some(base), complete: covered && !partial }
    }

    fn changes(&self, base: &Checkpoint, now: &Checkpoint, caps: &BTreeMap<String, Capability>, history: &checks::CheckHistory) -> Vec<Change> {
        let mut changes = vec![];
        let mut file_cues = vec![];
        let mut explained = BTreeSet::new();
        let t = &self.project.timeline;
        if let (Some(old), Some(inv)) = (&base.context, &t.inventory) {
            for (title, detail, evidence) in relationships::differences(old, &inv.context) {
                explained.extend(evidence.iter().map(|c| c.path.clone()));
                changes.push(Change { kind: "changed", title, detail, evidence });
            }
        }
        for (id, new) in &now.capabilities {
            let old = base.capabilities.get(id);
            if old.is_some_and(|o| o.digest == new.digest && o.name == new.name) {
                continue;
            }
            let Some(cap) = caps.get(id) else { continue };
            let (kind, detail) = match old {
                None if cap.facets.contains_key("conflict") => ("review", difference(new, new)),
                None => ("added", format!("新定位到这项能力。{}", cap.purpose)),
                Some(old) => match workflow_difference(old, new) {
                    Some(contrast) => ("changed", contrast),
                    None if old.facets == new.facets
                        || old.workflow.is_none() && new.workflow.is_some()
                        || new.facets.contains_key("conflict")
                        || old.facets.contains_key("conflict") =>
                    {
                        ("review", difference(old, new))
                    }
                    None => ("changed", difference(old, new)),
                },
            };
            let evidence = cap.evidence.clone();
            explained.extend(evidence.iter().map(|c| c.path.clone()));
            let target = if kind == "review" { &mut file_cues } else { &mut changes };
            target.push(Change { kind, title: new.name.clone(), detail, evidence });
        }
        for (id, old) in &base.capabilities {
            if !now.capabilities.contains_key(id) {
                let merged = t
                    .active()
                    .any(|d| d.entry.kind == Kind::Merge && !t.premise_changed(d, &now.capabilities) && d.entry.subject.as_ref() == Some(id));
                let detail = if merged {
                    "已手动合并到另一项能力，可在决策记录中查看依据。"
                } else {
                    "本次未找到原依据。可能已迁移、被移除或未能完整读取，请重新核对。"
                };
                changes.push(Change { kind: "review", title: old.name.clone(), detail: detail.into(), evidence: vec![] });
            }
        }
        for (id, issue) in &now.pending {
            let old = base.pending.get(id);
            if old == Some(issue) {
                continue;
            }
            let (kind, detail) = if issue.accepted {
                ("review", "已明确接受这次风险，原始执行结果保持不变。")
            } else if old.is_some_and(|p| p.accepted && p.basis == issue.basis) {
                ("review", "已撤回风险接受记录。原始检查仍待处理。")
            } else if old.is_some_and(|p| p.accepted) {
                ("review", "原先接受风险的依据有变化，需要重新核对。")
            } else if old.is_some() {
                ("review", "这项未决的依据或剩余检查有变化，仍需复查。")
            } else {
                ("added", "新增待确认事项，详见下方依据和复查步骤。")
            };
            changes.push(Change { kind, title: issue.title.clone(), detail: detail.into(), evidence: vec![] });
        }
        let passed = history.passed.iter().map(|p| (p.key.comparison_id(&p.session), p.at)).collect::<BTreeMap<_, _>>();
        for (id, old) in &base.pending {
            if !now.pending.contains_key(id) {
                let (kind, detail) = if !old.checks.is_empty() && old.checks.iter().all(|(k, at)| passed.get(k).is_some_and(|s| s >= at)) {
                    ("resolved", "相同检查已有复查通过记录。结果仅适用于那次执行。")
                } else if id.starts_with("brief-") {
                    ("review", "原提醒的归组或证据有变化。缺少同范围的复查通过记录，请核对当前未决项。")
                } else {
                    ("resolved", "先前的待核对状态已解除，相关记录可在下方查看。")
                };
                changes.push(Change { kind, title: old.title.clone(), detail: detail.into(), evidence: vec![] });
            }
        }
        for d in t.active().filter(|d| !base.decisions.contains(&d.id)) {
            let label = match d.entry.kind {
                Kind::Goal => "项目目标",
                Kind::Constraint => "约束",
                Kind::Decision => "决策",
                Kind::Accept => "风险处理",
                Kind::Link => "检查依据",
                Kind::Merge => "能力关联",
                Kind::Withdraw => continue,
            };
            changes.push(Change { kind: "changed", title: format!("{label}已更新"), detail: d.entry.text.clone(), evidence: vec![] });
        }
        // Creating and then withdrawing a record within the comparison
        // period has no net effect. Keep both entries in decision history.
        let mut relevant = base.decisions.clone();
        for d in t.decisions.iter().filter(|d| d.version > base.version) {
            if let Some(id) = &d.entry.supersedes
                && relevant.remove(id)
            {
                if d.entry.kind == Kind::Withdraw {
                    changes
                        .push(Change { kind: "changed", title: "已撤回原记录".into(), detail: d.entry.text.clone(), evidence: vec![] });
                } else {
                    relevant.insert(d.id.clone());
                }
            }
        }
        // Lead with concrete changes and user judgements. File-level cues
        // belong after those, even for alphabetically earlier components.
        changes.extend(file_cues);
        let mut paths = BTreeMap::new();
        for p in now.files.keys().chain(base.files.keys()) {
            if explained.contains(p) || base.files.get(p) == now.files.get(p) {
                continue;
            }
            let label = match (base.files.contains_key(p), now.files.contains_key(p)) {
                (false, _) => "本次开始记录",
                (_, false) => "本次没有读取到",
                _ => "内容有变化",
            };
            paths.insert(p, Citation { path: p.clone(), kind: "workspace".into(), label: label.into(), line: None });
        }
        if !paths.is_empty() {
            changes.push(Change {
                kind: "review",
                title: format!("另有 {} 处文件线索", paths.len()),
                detail: "两次采集的内容或范围不同，尚未判断对使用者的影响。".into(),
                evidence: paths.into_values().collect(),
            });
        }
        changes
    }

    fn caveats(&self, linked: bool, saved: bool, log: &ReviewLog) -> Vec<String> {
        let mut out = vec![];
        let t = &self.project.timeline;
        if !saved {
            out.push("当前记录只在本次运行中可见，不能设为接手起点。".into());
        }
        if !linked {
            out.push("当前未连接此目录。这里只展示本机已有记录，没有重新读取项目。".into());
        }
        if t.incomplete {
            out.push("未完成本次采集。请检查 Git 和仓库权限，当前保留上次可用的概览。".into());
        }
        if let Some(i) = &t.inventory {
            out.push(format!("核对了 {} 份项目文件。文档、实现和测试声明按来源列出，未运行仓库里的脚本。", i.files.len()));
            if i.omitted > 0 {
                out.push(format!("另有 {} 份候选文件因读取限制或状态变化未能核对。", i.omitted));
            }
            if !i.hidden_dispute_files.is_empty() {
                out.push(format!("有分歧的操作超过 12 项。另请核对以下文档中的结果说明。{}", i.hidden_dispute_files.iter().join("、")));
            }
        }
        if self.project.migrated {
            out.push("从旧快照迁移，只能恢复升级时仍在窗口内的证据。".into());
        }
        if let Some(dt) = self.project.covered_since.and_then(|s| chrono::DateTime::from_timestamp(s, 0)) {
            out.push(format!(
                "已知回合记录始于 {}。近期保留 {} 轮，未解决的检查另存摘要。",
                dt.with_timezone(&chrono::Local).format("%Y-%m-%d"),
                self.work_units.len()
            ));
        }
        out.extend(log.notices.iter().map(|s| s.to_string()));
        out
    }

    #[cfg(test)]
    pub(super) fn handoff(&self, period: Period, linked: bool, saved: bool, now: i64) -> Value {
        self.project_view(period, linked, saved, now).0
    }

    pub(super) fn project_view(&self, period: Period, linked: bool, saved: bool, now: i64) -> (Value, Checkpoint) {
        let t = &self.project.timeline;
        let inv = t.inventory.as_ref();
        let caps = t.effective();
        let history = self.unresolved();
        let summaries = t.summaries_for(&caps);
        let pending = self.issues_for(&history, &caps, &summaries);
        let passed = self.passes_for(&history, linked);
        let point = self.point_for(now, summaries, &pending);
        let proofs = passed.iter().filter(|p| !p.stale).map(|p| &p.id).collect::<BTreeSet<_>>();
        let comparison = self.comparison(period, now);
        let changes = comparison.base.map(|b| self.changes(b, &point, &caps, &history)).unwrap_or_default();
        let active = t.active().map(|d| &d.id).collect::<BTreeSet<_>>();
        let mut review = BTreeSet::new();
        let mut decisions = vec![];
        for d in t.decisions.iter().rev() {
            let current = active.contains(&d.id);
            let accepted = d.entry.kind == Kind::Constraint && point.pending.get(&format!("scope-{}", d.id)).is_some_and(|p| p.accepted);
            let stale = current
                && !accepted
                && (t.premise_changed(d, &point.capabilities)
                    || match d.entry.kind {
                        Kind::Accept => {
                            d.entry.subject.as_ref().and_then(|id| point.pending.get(id)).is_none_or(|i| Some(&i.basis) != d.basis.as_ref())
                        }
                        Kind::Link => d.entry.subject.as_ref().is_none_or(|id| !proofs.contains(id)),
                        _ => false,
                    });
            if stale
                && d.entry.kind != Kind::Accept
                && let Some(id) = &d.entry.capability_id
            {
                review.insert(id);
            }
            let mut row = json!(&d.entry);
            if t.expired_accepts.contains(&d.id) {
                row["expired"] = json!(true);
            }
            row.as_object_mut().unwrap().extend(
                json!({"id":d.id,"at":d.at,"version":d.version,"active":current,"stale":stale,"source":"user"}).as_object().unwrap().clone(),
            );
            decisions.push(row);
        }
        let current = linked && !t.incomplete && inv.is_some();
        let ordered = caps.values().sorted_by_key(|c| reading::order(c, &review)).collect_vec();
        let capabilities = ordered
            .iter()
            .map(|c| {
                let mut row = json!(c);
                row["needsReview"] = json!(!current || review.contains(&c.id));
                row
            })
            .collect_vec();
        let mut log = ReviewLog::recent(self);
        if !linked || t.incomplete {
            log.scenarios.clear();
        }
        let (action, reading) = reading::Guide {
            current,
            linked,
            saved,
            dirty: inv.is_some_and(|i| i.dirty),
            context: inv.map(|i| &i.context),
            pending: &pending,
            passed: &passed,
            decisions: &decisions,
            changes: &changes,
            log: &log,
        }
        .compose(&ordered);
        let name = inv.map(|i| i.name.as_str()).filter(|s| !s.is_empty()).unwrap_or("本地项目");
        let purpose = t
            .active()
            .rev()
            .find(|d| d.entry.kind == Kind::Goal && !t.premise_changed(d, &point.capabilities))
            .map(|d| d.entry.text.as_str())
            .or_else(|| inv.map(|i| i.purpose.as_str()))
            .filter(|s| !s.is_empty())
            .unwrap_or("还未记录项目目标。");
        let coverage = self.caveats(linked, saved, &log);
        (
            json!({"projectKey":self.project_key,"version":self.project.revision,"saved":saved,"updatedAt":t.updated,
            "acknowledgedVersion":t.acknowledged.as_ref().map(|p|p.version),"acknowledgedAt":t.acknowledged_at,
            "name":name,"purpose":purpose,"head":inv.and_then(|i|i.head.as_ref()),"dirty":inv.is_some_and(|i|i.dirty),
            "context":inv.map(|i|&i.context).cloned().unwrap_or_default(),
            "linked":linked,"coverage":coverage,"next":action,"reading":reading,
            "comparison":{"label":comparison.label,"since":comparison.base.map(|p|p.at),"complete":comparison.complete},
            "capabilities":capabilities,"changes":changes,"decisions":decisions,"pending":pending,
            "passed":passed,"observations":log.rows,"scenarios":log.scenarios}),
            point,
        )
    }
}
