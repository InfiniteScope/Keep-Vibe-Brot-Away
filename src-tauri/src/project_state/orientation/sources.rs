//! Build the outbound material from the scanner's inventory, never from a
//! user-edited view. Paths and line numbers are for the local reader only.
use super::*;
use capability::Inventory;

const MAX_INPUT: usize = 3800;
const PER_DOC: usize = 256 * 1024;

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) enum Kind {
    Description,
    Workflow,
    Passage,
    Route,
    Tradeoff,
    Commit,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct Row {
    pub id: usize,
    pub kind: Kind,
    pub text: String,
    #[serde(skip)]
    pub origin: String,
}

#[derive(Default)]
pub(super) struct Sources {
    pub rows: Vec<Row>,
    used: usize,
}

impl Sources {
    pub fn input(&self) -> String {
        serde_json::to_string_pretty(&self.rows).expect("local evidence is serializable")
    }

    fn add(&mut self, kind: Kind, text: String, origin: String) {
        if text.trim().is_empty() || self.rows.iter().any(|r| r.text == text) {
            return;
        }
        let id = self.rows.len() + 1;
        let row = Row { id, kind, text, origin };
        let size = llm::estimate_tokens(&serde_json::to_string_pretty(&row).unwrap()) + 8;
        if self.used + size < MAX_INPUT {
            self.used += size;
            self.rows.push(row);
        }
    }

    // Read the raw project inventory, never the user's effective capabilities
    // (which can contain manual merges) or their private override of the goal.
    fn claims(&mut self, inv: &Inventory) {
        let mut flows = inv.capabilities.values().filter(|c| c.id.starts_with("flow-") && !c.facets.contains_key("conflict")).collect_vec();
        flows.sort_by_key(|cap| {
            let doc = cap.evidence.iter().find(|e| e.kind == "document");
            (cap.output.is_empty(), cap.input.is_empty(), doc.map(|e| (&e.path, e.line)))
        });
        if let Some(overview) = inv.capabilities.get("overview")
            && let Some(e) =
                overview.evidence.iter().find(|e| matches!(e.kind.as_str(), "document" | "manifest") && inv.files.contains_key(&e.path))
            && !inv.purpose.is_empty()
        {
            let source = overview.evidence.iter().find(|s| s.label == "项目自述" || s.label == "软件包说明").unwrap_or(e);
            self.add(Kind::Description, inv.purpose.clone(), location(source));
        }
        for cap in flows.into_iter().take(10) {
            let docs = cap.evidence.iter().filter(|e| e.kind == "document" && inv.files.contains_key(&e.path)).collect_vec();
            if docs.is_empty() {
                continue;
            }
            let mut body = vec![cap.name.clone()];
            if !cap.purpose.is_empty() {
                body.push(cap.purpose.clone());
            }
            for (label, field) in [("输入", &cap.input), ("预期输出", &cap.output), ("限制", &cap.boundary)] {
                if !field.is_empty() && !cap.purpose.contains(field.as_str()) {
                    body.push(format!("{label}「{field}」"));
                }
            }
            if body.len() < 2 {
                continue;
            }
            self.add(Kind::Workflow, body.join(" · "), docs.into_iter().map(location).unique().join("，"));
        }
    }

    fn commits(&mut self, history: &Value) {
        let entries = history["groups"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|g| g["commits"].as_array().into_iter().flatten())
            .filter_map(|c| Some((c["id"].as_str()?, c["subject"].as_str()?)))
            .collect::<BTreeMap<_, _>>();
        for id in history["order"].as_array().into_iter().flatten().filter_map(Value::as_str).take(12) {
            if let Some(subject) = entries.get(id).filter(|s| !s.is_empty()) {
                // Disclose only the same short revision and already-filtered
                // subject that the person can inspect in the local preview.
                let origin = format!("提交 {}", truncate_chars(id, 8));
                self.add(Kind::Commit, format!("{origin} · {subject}"), origin);
            }
        }
    }

    fn passages(&mut self, path: &str, inv: &Inventory) -> Result<(), &'static str> {
        let root = project::open(path).map_err(|_| STALE)?;
        // A contradictory claim may span adjacent paragraphs. Exclude both
        // documents rather than letting a snippet reintroduce just one side.
        let disputed = inv
            .capabilities
            .values()
            .filter(|c| c.facets.contains_key("conflict"))
            .flat_map(|c| &c.evidence)
            .filter(|e| e.kind == "document")
            .map(|e| e.path.as_str())
            .chain(inv.hidden_dispute_files.iter().map(String::as_str))
            .collect::<BTreeSet<_>>();
        // Structured documentation shares the same opt-in, file validation
        // and size limit as ordinary passages. No calls or personal notes.
        let mut quotas = BTreeMap::new();
        let mut added = 0;
        let mut route_count = 0;
        let mut attach = |kind: Kind, text: String, refs: &[capability::Citation]| -> Result<(), &'static str> {
            let Some(first) = refs.first() else { return Ok(()) };
            let file = first.path.as_str();
            if disputed.contains(file)
                || refs.iter().any(|r| r.kind != "document" || r.path != file)
                || (kind == Kind::Route && route_count >= 2)
                || text.contains(['/', '\\', '@'])
                || added >= 6
            {
                return Ok(());
            }
            let count = quotas.entry(first.path.clone()).or_insert(0usize);
            if *count >= 3 {
                return Ok(());
            }
            if *count == 0 {
                let contents = project::read(&root, file, PER_DOC).map_err(|_| STALE)?;
                if inv.files.get(file) != Some(&review::fingerprint(&contents)) {
                    return Err(STALE);
                }
            }
            let total = self.rows.len();
            self.add(kind, text, refs.iter().map(location).unique().join("，"));
            if total != self.rows.len() {
                *count += 1;
                added += 1;
                if kind == Kind::Route {
                    route_count += 1;
                }
            }
            Ok(())
        };
        for r in inv.context.routes.iter().filter(|r| r.channel == "diagram") {
            let Some(first) = r.steps.first() else {
                continue;
            };
            let mut trace = first.clone();
            for (message, step) in r.messages.iter().zip(&r.steps[1..]) {
                if !message.is_empty() {
                    trace.push_str(&format!(" 〔{message}〕"));
                }
                trace.push_str(&format!(" → {step}"));
            }
            attach(Kind::Route, trace, &r.evidence)?;
        }
        for d in &inv.context.choices {
            let mut fields = vec![if d.accepted { "已采纳的设计记录" } else { "文档说明" }.to_owned()];
            for (key, value) in [("选择", &d.decision), (d.reason_label(), &d.reason), ("代价", &d.cost), ("备选", &d.alternative)] {
                if !value.is_empty() {
                    fields.push(format!("{key}「{value}」"));
                }
            }
            attach(Kind::Tradeoff, fields.join(" · "), &d.evidence)?;
        }
        let paths = inv
            .files
            .iter()
            .filter(|(p, _)| {
                if disputed.contains(p.as_str()) {
                    return false;
                }
                let p = p.to_ascii_lowercase();
                matches!(p.as_str(), "readme.md" | "readme.rst" | "readme") || (p.starts_with("docs/") && p.ends_with(".md"))
            })
            .sorted_by_key(|(p, _)| (p.contains('/'), *p));
        for (file, fingerprint) in paths {
            if added >= 8 {
                break;
            }
            let content = project::read(&root, file, PER_DOC).map_err(|_| STALE)?;
            if &review::fingerprint(&content) != fingerprint {
                return Err(STALE);
            }
            let mut count = quotas.get(file).copied().unwrap_or_default();
            if count >= 3 {
                continue;
            }
            for (n, text) in baseline::current_passages(file, &content) {
                let origin = format!("{file}:{n}");
                if self.rows.iter().any(|r| r.origin.split('，').any(|s| s == origin) || r.text.contains(&text)) {
                    continue;
                }
                self.add(Kind::Passage, text, origin);
                count += 1;
                added += 1;
                if count >= 3 || added >= 8 {
                    break;
                }
            }
        }
        Ok(())
    }
}

fn location(e: &capability::Citation) -> String {
    e.line.map_or_else(|| e.path.clone(), |n| format!("{}:{n}", e.path))
}

pub(super) fn collect(inv: &Inventory, history: &Value, docs: Option<&str>) -> Result<Sources, &'static str> {
    let mut sources = Sources::default();
    sources.claims(inv);
    sources.commits(history);
    if let Some(path) = docs {
        sources.passages(path, inv)?;
    }
    if sources.rows.is_empty() {
        return Err("还没有可供解读的当前项目资料。");
    }
    Ok(sources)
}
