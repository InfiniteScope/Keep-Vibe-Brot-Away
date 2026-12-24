//! Project handoff is a local view. Keep command bodies and execution output
//! out of this projection as well as all the existing external channels.
use super::*;
use capability::Citation;
use decisions::Kind;
use timeline::digest;
use workunit::CheckKey;

records! {view derive(Clone,Debug)
    pub(super) struct Issue {
        pub id:String, pub title:String, pub detail:String, pub next:String, pub at:i64, pub accepted:bool,
        pub evidence:Vec<Citation>, #[serde(skip)] pub basis:String, #[serde(skip)] pub checks:Vec<(String,i64)>,
    }
    pub(super) struct Pass {
        pub id:String, pub label:String, pub at:i64, pub detail:String, pub stale:bool,
        pub scope:String, pub limit:&'static str,
    }
}

fn label(key: CheckKey) -> String {
    match key.describe() {
        Some((name, Check::Test)) => format!("{name} 测试"),
        Some((name, _)) => name.into(),
        _ => "命令检查".into(),
    }
}

// Resolve each turn's evidence once per projection. A single turn can carry
// nearly 200 checks with the same command and different working directories.
type Directories<'a> = HashMap<&'a str, HashMap<CheckKey, &'a str>>;

fn context<'a>(unit: Option<&'a WorkUnit>, key: CheckKey, cache: &mut Directories<'a>) -> String {
    if !key.scoped {
        return "执行目录未核实".into();
    }
    let Some(u) = unit else { return "已保留范围摘要，原回合已移出近期记录".into() };
    let checks = cache.entry(&u.id).or_insert_with(|| {
        let dirs = u.executions.iter().map(|e| (&e.event_id, e.cwd.as_str())).collect::<HashMap<_, _>>();
        u.scoped_checks().into_iter().filter_map(|(k, test)| Some((k, *dirs.get(&test.evidence)?))).collect()
    });
    if let Some(cwd) = checks.get(&key) {
        if u.project_id == format!("proj_{}", project_key(cwd)) {
            return "仓库根目录".into();
        }
        if let Some(last) = cwd.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().filter(|p| review::visible(p)) {
            return format!("目录 …/{}", truncate_chars(last, 64));
        }
    }
    "已保留执行范围摘要".into()
}

impl Pass {
    // A new execution replaces just this combination of session, directory
    // and arguments. The unit suffix continues to identify the actual run.
    pub(super) fn same_scope(&self, other: &str) -> bool {
        self.id.rsplit_once('-').zip(other.rsplit_once('-')).is_some_and(|((left, _), (right, _))| left == right)
    }
}

impl store::CognitionSnapshot {
    pub(super) fn passes(&self) -> Vec<Pass> {
        self.passes_for(&self.unresolved(), true)
    }

    pub(super) fn passes_for(&self, history: &checks::CheckHistory, linked: bool) -> Vec<Pass> {
        let t = &self.project.timeline;
        let mut directories = Directories::new();
        history
            .passed
            .iter()
            .rev()
            .map(|p| {
                let launch = self.work_units.iter().find(|u| u.id == p.unit);
                let stale = !linked
                    || p.changed
                    || t.incomplete
                    || !p.key.scoped
                    || p.head.is_none()
                    || t.inventory.as_ref().is_none_or(|i| i.head != p.head || i.dirty);
                let scope = context(launch, p.key, &mut directories);
                let head = p.head.as_ref().and_then(|h| h.get(..8)).map_or("未记录版本".into(), |v| format!("收口时的提交为 {v}"));
                let limit = match p.key.describe() {
                    Some((_, Check::CompileTests)) => "只编译了测试，未执行用例。",
                    Some((_, Check::Test)) => "仅记录该命令成功退出，未核对用例范围。",
                    _ => "不能用这条结果证明功能验收通过。",
                };
                let status = if stale { " 当前版本需重新核对。" } else { "" };
                Pass {
                    id: format!("pass-{}-{}", p.key.comparison_id(&p.session), digest(&p.unit)),
                    label: label(p.key),
                    at: p.at,
                    stale,
                    detail: format!("{scope}。{head}。{limit}{status}"),
                    scope,
                    limit,
                }
            })
            .collect()
    }

    pub(super) fn issues_for(
        &self, history: &checks::CheckHistory, caps: &BTreeMap<String, capability::Capability>, summaries: &BTreeMap<String, timeline::Summary>,
    ) -> Vec<Issue> {
        let t = &self.project.timeline;
        let mut issues = vec![];
        let mut directories = Directories::new();
        for g in &history.groups {
            let unit = self.work_units.iter().find(|u| u.id == g.unit);
            let mut evidence = vec![];
            let mut similar = false;
            for a in &g.open {
                similar |= history.passed.iter().any(|p| {
                    p.session == g.session
                        && p.key != a.key
                        && a.key.describe().is_some()
                        && p.key.describe() == a.key.describe()
                        && p.ended_at.zip(a.ended_at).map_or(p.at >= a.latest, |(pass, failure)| pass >= failure)
                });
                let info = context(unit, a.key, &mut directories);
                evidence.push(Citation {
                    kind: "execution".into(),
                    path: String::new(),
                    line: None,
                    label: format!("{} · {info}", label(a.key)),
                });
            }
            let n = g.open.len();
            let title = if n > 1 { format!("{n} 项检查仍需复查") } else { format!("{}未通过", label(g.open[0].key)) };
            let detail = if similar {
                "有同类检查通过，但无法确认执行范围一致，这次失败仍需复查。".into()
            } else if n < g.original.len() {
                format!("原有 {} 项失败，仍有 {n} 项没有对应的通过记录。", g.original.len())
            } else {
                "没有在同一会话中看到执行范围一致的通过记录。".into()
            };
            let next = if !g.open[0].key.scoped {
                "先核对原执行目录、参数和测试范围，缺少目录的记录无法自动匹配到其他范围。"
            } else {
                g.open[0].key.describe().map_or("核对第一处错误，再使用相同目录和参数复查。", |(_, c)| c.advice())
            };
            issues.push(Issue {
                id: g.brief_id.clone(),
                title,
                detail,
                next: next.into(),
                at: g.at,
                accepted: false,
                evidence,
                basis: digest(&g.open),
                checks: g.open.iter().map(|a| (a.key.comparison_id(&g.session), a.latest)).collect(),
            });
        }
        for risk in t.risks.values() {
            let (title, impact, check) = risk.kind.guide();
            let fingerprint = t.inventory.as_ref().and_then(|i| i.files.get(&risk.path));
            let current = !t.incomplete && fingerprint == Some(&risk.after);
            let detail =
                if current { impact.into() } else { format!("这是先前的观察，当前依据已变化或不再可读。{impact}") };
            let citation = Citation { kind: "workspace".into(), path: risk.path.clone(), line: None, label: "变化时的静态依据".into() };
            issues.push(Issue {
                id: risk.id.clone(),
                title: if current { title.into() } else { format!("需复核早先的观察「{title}」") },
                detail,
                next: if current {
                    check.into()
                } else {
                    format!("当前依据已变化或不可读。先核对最新内容，再决定是否仍需处理。{check}")
                },
                at: risk.at,
                accepted: false,
                evidence: vec![citation],
                basis: digest((risk, fingerprint, t.incomplete)),
                checks: vec![],
            });
        }
        for d in t.active().filter(|d| d.entry.kind == Kind::Constraint && t.premise_changed(d, summaries)) {
            let cap = d.entry.capability_id.as_ref().and_then(|id| caps.get(id));
            let title = if t.incomplete {
                "约束所依据的项目状态暂时无法核对"
            } else if d.entry.capability_id.is_none() {
                "项目约束的适用范围需要复核"
            } else {
                "约束所依据的项目状态已变化"
            };
            let basis = digest((t.segment, timeline::Timeline::basis(&d.entry, summaries)));
            let hint = "请对照当前输入、输出和适用范围复核原约束。仅凭依据变化暂不能判定违反约束。";
            let evidence = cap.map(|c| c.evidence.clone()).unwrap_or_default();
            issues.push(Issue {
                id: format!("scope-{}", d.id),
                title: title.into(),
                detail: format!("「{}」", d.entry.text),
                next: hint.into(),
                at: t.updated.max(d.at),
                accepted: false,
                evidence,
                basis: if t.incomplete { digest(("unavailable", basis)) } else { basis },
                checks: vec![],
            });
        }
        issues.sort_by_key(|issue| (issue.id.starts_with("scope-"), Reverse(issue.at)));
        for d in t.active().filter(|d| d.entry.kind == Kind::Accept && d.segment == t.segment) {
            if let Some(issue) = issues.iter_mut().find(|i| Some(&i.id) == d.entry.subject.as_ref() && Some(&i.basis) == d.basis.as_ref()) {
                issue.accepted = true;
            }
        }
        issues.sort_by_key(|i| i.accepted);
        issues
    }

    pub(super) fn issues(&self) -> Vec<Issue> {
        let t = &self.project.timeline;
        let caps = t.effective();
        self.issues_for(&self.unresolved(), &caps, &t.summaries_for(&caps))
    }
}
