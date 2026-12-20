//! The local reading guide points into the ledger. It never creates a
//! decision, marks a check passed, or advances the user's position.
use super::*;
use verification::{Issue, Pass};

pub(super) fn workflow(c: &Capability) -> bool {
    c.id.starts_with("flow-")
}

// Prefer explicit outcomes over the number of incidental mentions. If the
// user guide has an order, follow it rather than the hash of an action name.
pub(super) fn order<'a>(c: &'a Capability, review: &BTreeSet<&String>) -> impl Ord + use<'a> {
    let doc = c.evidence.iter().find(|e| e.kind == "document");
    (
        !review.contains(&c.id),
        !c.facets.contains_key("conflict"),
        match c.id.as_str() {
            _ if workflow(c) => 0,
            "overview" | "build" | "test" | "desktop" | "web" | "cli" => 2,
            _ => 1,
        },
        c.output.is_empty(),
        c.input.is_empty() && !c.facets.contains_key("trigger"),
        !c.evidence.iter().any(|e| e.kind == "implementation"),
        doc.is_none_or(|d| d.path.contains('/')),
        doc.and_then(|d| d.line).unwrap_or(usize::MAX),
        c.name.as_str(),
    )
}

pub(super) struct Guide<'a> {
    pub current: bool,
    pub linked: bool,
    pub saved: bool,
    pub dirty: bool,
    pub context: Option<&'a capability::ProjectContext>,
    pub pending: &'a [Issue],
    pub passed: &'a [Pass],
    pub decisions: &'a [Value],
    pub changes: &'a [Change],
    pub log: &'a ReviewLog,
}

fn clip(text: &str, limit: usize) -> String {
    let text = text.trim().trim_end_matches(['。', '.', '!', '！']);
    if text.chars().count() > limit { format!("{}…", truncate_chars(text, limit)) } else { text.into() }
}

struct Advice {
    text: String,
    target: &'static str,
    flow: Option<String>,
}

fn to(target: &'static str, text: impl Into<String>) -> Advice {
    Advice { text: text.into(), target, flow: None }
}

impl Guide<'_> {
    fn focus(&self, flows: &[&Capability]) -> Advice {
        if !self.saved {
            return to("coverage", "当前记录未能保存。请先检查数据目录权限，再刷新接手页。");
        }
        if let Some(issue) = self.pending.iter().find(|i| !i.accepted) {
            return to("checks", format!("{}。{}", issue.title.trim_end_matches(['。', '？']), issue.next));
        }
        if !self.linked {
            return to("coverage", "当前显示上次保存的记录。重新连接项目仓库后才能核对现状。");
        }
        if !self.current {
            return to("coverage", "本次没有读到完整的仓库状态。检查路径和 Git 权限后刷新。");
        }
        if let Some(d) = self.decisions.iter().find(|d| d["active"] == true && d["stale"] == true) {
            let text =
                d["text"].as_str().filter(|s| !s.is_empty()).map(|s| format!("「{}」", clip(s, 36))).unwrap_or_else(|| "这条记录".into());
            return to("decisions", format!("{text}的依据已变化。对照原来的理由，确认今天是否仍然适用。"));
        }
        if let Some(cap) = flows.iter().find(|c| c.facets.contains_key("conflict")) {
            return Advice {
                text: format!("「{}」的结果有不同说法。对照两处说明和同一个样例，确认当前版本的实际结果。", cap.name),
                target: "capabilities",
                flow: Some(cap.id.clone()),
            };
        }
        if !self.pending.is_empty() {
            return to("checks", "当前风险都已记录接受理由。继续前可查看这些理由和适用范围，检查结果仍按实际执行显示。");
        }
        if let Some(first) = self.log.scenarios.first() {
            return to("checks", format!("{}。{}", clip(&first.risk, 56), first.check));
        }
        // A user link only counts for this exact execution and version. A
        // successful build alone cannot settle what a user will see.
        let verified = |cap: &&Capability| {
            self.decisions.iter().any(|d| {
                d["active"] == true
                    && d["stale"] == false
                    && d["kind"] == "link"
                    && d["capabilityId"] == cap.id
                    && self.passed.iter().any(|p| !p.stale && d["subject"] == p.id)
            })
        };
        let outstanding = flows.iter().copied().filter(|cap| !verified(cap)).collect_vec();
        let changed = |cap: &&Capability| {
            self.changes
                .iter()
                .any(|c| matches!(c.kind, "added" | "changed") && c.title == cap.name && c.evidence == cap.evidence && !c.evidence.is_empty())
        };
        if let Some(cap) = outstanding.iter().copied().find(changed).or_else(|| outstanding.first().copied()) {
            let name = &cap.name;
            let text = if !cap.output.is_empty() {
                let output = clip(&cap.output, 64);
                let step = cap.facets.get("trigger").filter(|s| !s.is_empty()).unwrap_or(&cap.input);
                if step.is_empty() {
                    format!("查看「{name}」的实际记录，核对文档中的预期“{output}”。")
                } else {
                    format!("核对「{name}」的记录。按文档说明，“{}”后的预期是“{output}”。", clip(step, 44))
                }
            } else if !cap.boundary.is_empty() {
                format!("核对「{name}」的限制。{}。", clip(&cap.boundary, 70))
            } else if !cap.input.is_empty() {
                format!("查找「{name}」的记录。已有输入线索「{}」，还缺少完成后的结果。", clip(&cap.input, 50))
            } else {
                format!("「{name}」只有操作说明，缺少完成标准。请核对操作前后的可见变化。")
            };
            return Advice { text, target: "capabilities", flow: Some(cap.id.clone()) };
        }
        if let Some(change) = self.changes.iter().find(|c| c.kind != "resolved" && !c.evidence.is_empty()) {
            return to("changes", format!("先看「{}」。{}", clip(&change.title, 40), clip(&change.detail, 72)));
        }
        if flows.is_empty()
            && let Some(context) = self.context
        {
            if let Some(route) = context.routes.iter().find(|r| r.channel == "diagram") {
                let start = clip(&route.steps[0], 34);
                let end = clip(route.steps.last().unwrap(), 34);
                return to("relationships", format!("选一条从「{start}」开始的记录，沿文档中的路径核对它是否到达「{end}」。"));
            }
            if let Some(choice) = context.choices.first() {
                return to(
                    "relationships",
                    format!("核对「{}」在当前实现中是否仍然成立，并查一条能体现影响的记录。", clip(&choice.decision, 48)),
                );
            }
            if let Some(route) = context.routes.first() {
                return to("relationships", format!("对照同一次操作的发起和处理记录，确认「{}」是否真正送达。", clip(&route.title, 48)));
            }
        }
        if self.dirty {
            return to("coverage", "工作区还有未提交内容，提交历史不包含这部分修改。继续前先核对当前工作区。");
        }
        if !flows.is_empty() {
            return to("checks", "现有操作均已关联检查。请核对执行范围是否覆盖这次打算使用的场景。");
        }
        to("capabilities", "还缺少使用说明。可在项目自述中记下一组真实的输入、预期结果和限制。")
    }

    pub(super) fn compose(&self, ordered: &[&Capability]) -> (String, Value) {
        let flows = ordered.iter().copied().filter(|c| self.current && workflow(c)).collect_vec();
        let advice = self.focus(&flows);
        let rationale = self
            .decisions
            .iter()
            .find(|d| {
                d["active"] == true
                    && d["stale"] == false
                    && matches!(d["kind"].as_str(), Some("goal" | "constraint" | "decision"))
                    && d["reason"].as_str().is_some_and(|s| !s.trim().is_empty())
            })
            .map(|d| json!({"source":"user","id":d["id"],"text":d["text"],"reason":d["reason"],"cost":d["cost"]}));
        let verified = self.passed.iter().filter(|p| !p.stale).count();
        let recent = self
            .changes
            .iter()
            .filter(|c| matches!(c.kind, "added" | "changed" | "resolved"))
            .sorted_by_key(|c| !flows.iter().any(|cap| cap.name == c.title && cap.evidence == c.evidence))
            .take(2)
            .map(|c| {
                let title = clip(&c.title, 32);
                match c.kind {
                    "resolved" => format!("已处理「{title}」"),
                    "added" if c.evidence.is_empty() => format!("新增待确认项「{title}」"),
                    "added" => format!("新发现「{title}」"),
                    "changed" if c.evidence.is_empty() => title,
                    "changed" if c.detail.starts_with("文档中") => format!("「{title}」{}", clip(&c.detail, 58)),
                    _ => format!("「{title}」的依据有变化"),
                }
            })
            .join("，");
        let disputed = flows.iter().any(|c| c.facets.contains_key("conflict"));
        (
            advice.text,
            json!({
                "current": self.current,
                "target": advice.target,
                "flow": advice.flow,
                "rationale": rationale,
                "checks": verified,
                "disputed": disputed,
                "net": recent,
                "recent": "",
            }),
        )
    }
}
