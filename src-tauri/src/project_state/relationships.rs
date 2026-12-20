//! Compare only like-for-like subjects. No comparison by array position,
//! incidental line number, or shared words across unrelated diagrams.
use super::*;
use capability::{Citation, ProjectContext};
use timeline::digest;

pub(super) type Baseline = BTreeMap<String, BTreeSet<String>>;
type Difference = (String, String, Vec<Citation>);

pub(super) fn valid(items: &Baseline) -> bool {
    items.len() <= 360
        && items.iter().all(|(id, values)| {
            id.len() == 32
                && id.bytes().all(|b| b.is_ascii_hexdigit())
                && values.len() <= 24
                && values.iter().all(|s| {
                    s.len() <= 2048 && !s.chars().any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
                })
        })
}

struct Fact<'a> {
    title: &'a str,
    subject: &'static str,
    origin: (usize, Option<usize>),
    values: BTreeSet<String>,
    sources: Vec<&'a Citation>,
}

fn facts(data: &ProjectContext) -> BTreeMap<String, Fact<'_>> {
    let mut result = BTreeMap::<String, Fact>::new();
    let mut ambiguous = BTreeSet::new();
    for route in &data.routes {
        let Some(file) = route.evidence.first() else { continue };
        let diagram = route.channel == "diagram";
        for (i, (edge, message)) in route.steps.windows(2).zip(&route.messages).enumerate() {
            let origin = (route.group, route.node_ids.get(i).copied());
            let value = if diagram && !message.is_empty() { format!("{} → {}", message, edge[1]) } else { edge[1].clone() };
            let (id, title, subject) = if diagram {
                (digest(("route", &file.path, &route.title, &edge[0])), edge[0].as_str(), "下游")
            } else {
                (digest((&route.channel, &edge[0], message)), message.as_str(), "处理端")
            };
            let fact = result.entry(id.clone()).or_insert_with(|| Fact { title, subject, origin, values: BTreeSet::new(), sources: vec![] });
            if fact.origin != origin {
                ambiguous.insert(id);
                continue;
            }
            fact.values.insert(value);
            for source in &route.evidence {
                if !fact.sources.contains(&source) {
                    fact.sources.push(source);
                }
            }
        }
    }
    for choice in &data.choices {
        let Some(file) = choice.evidence.first() else { continue };
        for (label, value) in
            [("选择", &choice.decision), (choice.reason_label(), &choice.reason), ("代价", &choice.cost), ("备选方案", &choice.alternative)]
        {
            let id = digest(("choice", &file.path, &choice.title, label));
            let item = Fact {
                title: &choice.title,
                subject: label,
                origin: (0, None),
                values: (!value.is_empty()).then(|| value.clone()).into_iter().collect(),
                sources: choice.evidence.iter().collect(),
            };
            if result.insert(id.clone(), item).is_some() {
                ambiguous.insert(id);
            }
        }
    }
    result.retain(|key, _| !ambiguous.contains(key));
    result
}

pub(super) fn summarize(data: &ProjectContext) -> Baseline {
    facts(data).into_iter().map(|(id, f)| (id, f.values)).collect()
}

pub(super) fn differences(before: &Baseline, current: &ProjectContext) -> Vec<Difference> {
    let mut result = Vec::new();
    for (id, item) in facts(current) {
        let Some(old) = before.get(&id) else { continue };
        if old == &item.values {
            continue;
        }
        let a = old.difference(&item.values).join("、");
        let b = item.values.difference(old).join("、");
        let source = if item.subject == "处理端" { "代码中" } else { "文档中" };
        let field = item.subject;
        let detail = if a.is_empty() {
            format!("{source}新增的{field}为「{b}」。")
        } else if b.is_empty() {
            format!("{source}这次未再读到原{field}「{a}」，需核对适用范围。")
        } else {
            format!("{source}{field}从「{a}」变为「{b}」。")
        };
        let title = format!("{} · {field}", item.title);
        result.push((title, detail, item.sources.into_iter().cloned().collect()));
    }
    result.sort_by(|a, b| a.0.cmp(&b.0));
    result
}
