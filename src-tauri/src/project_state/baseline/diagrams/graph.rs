use super::*;

pub(super) fn name(raw: &str) -> Option<String> {
    let text = raw.trim().trim_matches('"').trim().trim_matches('\x60');
    // Permit an array type or a list of roles, without accepting links,
    // command arguments, addresses or Mermaid's HTML/JavaScript extensions.
    if text.starts_with('/')
        || text.contains("//")
        || text.contains("..")
        || text.contains([';', ':', '：', '%'])
        || text.contains('/') && (text.matches('/').count() > 1 || text.contains('\\'))
    {
        return None;
    }
    let plain = text.replace("[]", "").replace('/', "、");
    entries::prose(&plain, 76)?;
    Some(text.to_string())
}

struct Link {
    from: String,
    to: String,
    message: String,
    start: usize,
    line: usize,
}

#[derive(Default)]
pub(super) struct Graph {
    names: BTreeMap<String, (String, usize)>,
    links: Vec<Link>,
    ambiguous: bool,
    sequence: bool,
}

impl Graph {
    // Text diagrams have no explicit node identifiers. Repeated labels on
    // separate lines denote separate occurrences, except for an explicit
    // continuation, indentation or arrow referencing an earlier occurrence.
    pub(super) fn occurrence(&mut self, label: String, line: usize, position: usize) -> String {
        let id = format!("@{line}-{position}");
        self.names.insert(id.clone(), (label, line));
        id
    }

    pub(super) fn connect(&mut self, from: &str, to: &str, message: &str, start: usize, line: usize) {
        if self.links.len() < 64 && from != to {
            self.links.push(Link { from: from.into(), to: to.into(), message: message.into(), start, line });
        }
    }

    fn label(&mut self, id: &str, raw: &str, line: usize) -> Option<()> {
        let Some(label) = name(raw) else {
            self.ambiguous = true;
            return None;
        };
        if self.names.len() >= 128 {
            self.ambiguous = true;
            return None;
        }
        let prior = self.names.entry(id.into()).or_insert((label.clone(), line));
        self.ambiguous |= label != prior.0;
        Some(())
    }

    fn node<'a>(&mut self, expr: &'a str, line: usize) -> Option<&'a str> {
        let s = expr.trim();
        let end = s.find(['[', '(', '{']).unwrap_or(s.len());
        let id = s[..end].trim();
        if id.is_empty() || id.len() > 48 || !id.chars().all(|c| c.is_alphanumeric() || "-_".contains(c)) {
            return None;
        }
        if let Some(open) = s[end..].chars().next() {
            let close = match open {
                '[' => ']',
                '{' => '}',
                _ => ')',
            };
            let label = s[end..].trim_start_matches(open).strip_suffix(close)?.trim_end_matches(close);
            self.label(id, label, line)?;
        }
        Some(id)
    }

    pub(super) fn statement(&mut self, raw: &str, n: usize) {
        if raw.starts_with("%%") || raw.contains("::") {
            return;
        }
        let mut parts = raw.split("-->");
        let first = parts.next().unwrap_or_default();
        let (left, mut note) = first.split_once(" -- ").unwrap_or((first, ""));
        let Some(mut from) = self.node(left, n) else {
            return;
        };
        for part in parts.take(14) {
            let tail = part.trim();
            let (label, to) = if let Some(rest) = tail.strip_prefix('|') {
                let Some(pair) = rest.split_once('|') else { return };
                pair
            } else {
                (note, tail)
            };
            let (expr, next) = to.split_once(" -- ").unwrap_or((to, ""));
            let Some(destination) = self.node(expr, n) else { return };
            let message = if label.trim().is_empty() {
                String::new()
            } else {
                let Some(text) = name(label) else { return };
                text
            };
            self.connect(from, destination, &message, n, n);
            from = destination;
            note = next;
        }
    }

    pub(super) fn sequence(&mut self, raw: &str, n: usize) {
        self.sequence = true;
        if let Some(def) = raw.strip_prefix("participant ").or_else(|| raw.strip_prefix("actor ")) {
            if let Some((id, label)) = def.split_once(" as ") {
                self.label(id.trim(), label, n);
            }
            return;
        }
        let Some((call, message)) = raw.split_once(':') else { return };
        let Some((from, to)) = ["-->>", "->>", "-->", "->"].into_iter().find_map(|a| call.split_once(a)) else {
            return;
        };
        let (Some(start), Some(end), Some(label)) = (self.node(from, n), self.node(to.trim_start_matches(['+', '-']), n), name(message)) else {
            return;
        };
        self.connect(start, end, &label, n, n);
    }

    // Never join separate diagrams by node name, or infer new calls from
    // two nonconsecutive messages in a sequence diagram.
    pub(super) fn write(&self, path: &str, title: &str, group: usize, out: &mut Vec<Route>) {
        if self.ambiguous || self.links.is_empty() {
            return;
        }
        let offset = out.len();
        let mut budget = 160;
        let mut traces = Vec::new();
        let mut roots = self.links.iter().filter(|edge| self.sequence || !self.links.iter().any(|p| p.to == edge.from)).peekable();
        if roots.peek().is_none() {
            self.walk(&mut budget, vec![&self.links[0]], &mut traces);
        }
        for edge in roots {
            self.walk(&mut budget, vec![edge], &mut traces);
        }
        let resolve = |key: &String| self.names.get(key).map_or_else(|| name(key), |(label, _)| Some(label.clone()));
        let mut ids = BTreeMap::new();
        for trace in traces {
            if out.len() >= MAX_ROUTES || out.len() >= offset + 8 {
                break;
            }
            let keys = std::iter::once(&trace[0].from).chain(trace.iter().map(|e| &e.to)).collect_vec();
            let Some(steps) = keys.iter().map(|s| resolve(s)).collect::<Option<Vec<_>>>() else { continue };
            let node_ids = keys
                .iter()
                .map(|&key| {
                    let next = ids.len() + 1;
                    *ids.entry(key).or_insert(next)
                })
                .collect_vec();
            let messages = trace.iter().map(|e| e.message.clone()).collect_vec();
            if out[offset..].iter().any(|r| r.node_ids == node_ids && r.messages == messages) {
                continue;
            }
            let positions = trace
                .iter()
                .flat_map(|e| [e.start, e.line])
                .chain(keys.iter().filter_map(|k| self.names.get(*k).map(|(_, n)| *n)))
                .collect::<BTreeSet<_>>();
            let evidence = positions
                .into_iter()
                .map(|line| Citation { kind: "document".into(), path: path.into(), line: Some(line), label: title.into() })
                .collect();
            out.push(Route { title: title.into(), channel: "diagram".into(), group, steps, node_ids, messages, evidence });
        }
    }

    fn walk<'a>(&'a self, budget: &mut usize, trace: Vec<&'a Link>, out: &mut Vec<Vec<&'a Link>>) {
        if *budget == 0 || out.len() >= MAX_ROUTES {
            return;
        }
        *budget -= 1;
        let last = trace.last().unwrap();
        if !self.sequence && trace.len() < 12 && !trace.iter().any(|e| e.from == last.to) {
            let mut extended = false;
            for edge in self.links.iter().filter(|l| l.from == last.to) {
                let mut path = trace.clone();
                path.push(edge);
                self.walk(budget, path, out);
                extended = true;
            }
            if extended {
                return;
            }
        }
        out.push(trace);
    }
}
