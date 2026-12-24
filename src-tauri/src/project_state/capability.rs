//! Local evidence for a project at a particular checkout. Declarations and
//! observed entry points never confer a passing result.
use crate::prelude::*;

records! { derive(Debug, Default, PartialEq, Eq)
    pub(crate) struct Inventory {
        pub head: Option<String>, pub branch: Option<String>, pub dirty: bool,
        pub name: String, pub purpose: String,
        pub capabilities: BTreeMap<String, Capability>,
        pub files: BTreeMap<String, String>, pub omitted: usize,
        // Keep the local paths, not the discarded claims. Optional passages
        // must honor disagreements even when the reading list is full.
        #[serde(default,skip_serializing_if="BTreeSet::is_empty")]
        pub hidden_dispute_files: BTreeSet<String>,
        #[serde(default,skip_serializing_if="ProjectContext::is_empty")]
        pub context: ProjectContext,
    }

    pub(crate) struct ProjectContext {
        pub routes:Vec<Route>, pub choices:Vec<Tradeoff>,
        #[serde(default,skip_serializing_if="Vec::is_empty")] pub notes:Vec<Note>,
    }

    pub(crate) struct Note {
        pub subject:String, pub source:Citation,
    }

    /// Each message belongs only to the transition between adjacent steps.
    /// A static pair of declarations cannot establish a runtime dependency.
    pub(crate) struct Route {
        pub title:String, pub channel:String, pub group:usize, pub steps:Vec<String>,
        // Local to one diagram. A display name is not a node identity.
        #[serde(default,skip_serializing_if="Vec::is_empty")] pub node_ids:Vec<usize>,
        pub messages:Vec<String>, pub evidence:Vec<Citation>,
    }

    /// Decisions documented by the project. These never become user decisions.
    pub(crate) struct Tradeoff {
        pub title:String, pub decision:String, pub reason:String, pub cost:String,
        pub alternative:String, pub accepted:bool, pub evidence:Vec<Citation>,
    }

    pub(crate) struct Capability {
        pub id: String, pub name: String, pub purpose: String,
        pub input: String, pub output: String, pub boundary: String,
        pub dependencies: Vec<String>, pub evidence: Vec<Citation>,
        pub facets: BTreeMap<String, String>, pub next: String,
    }

    pub(crate) struct Citation {
        pub kind: String, pub path: String, pub line: Option<usize>, pub label: String,
    }
}

impl Capability {
    pub(super) fn cite(&mut self, kind: &str, path: &str, line: Option<usize>, label: &str) {
        let citation = Citation { kind: kind.into(), path: path.into(), line, label: label.into() };
        if !self.evidence.contains(&citation) {
            self.evidence.push(citation);
        }
    }

    pub(super) fn facet(&mut self, key: &str, value: &str) {
        self.facets.insert(key.into(), value.into());
    }

    pub(super) fn needs(&mut self, name: &str) {
        if !self.dependencies.iter().any(|d| d == name) {
            self.dependencies.push(name.into());
        }
    }
}

impl Inventory {
    pub(super) fn include(&mut self, capability: Capability) {
        if !capability.evidence.is_empty() {
            self.capabilities.insert(capability.id.clone(), capability);
        }
    }
}

impl ProjectContext {
    fn is_empty(&self) -> bool {
        self.routes.is_empty() && self.choices.is_empty() && self.notes.is_empty()
    }

    fn consistent_nodes(&self) -> bool {
        let mut names = BTreeMap::new();
        for route in &self.routes {
            for (id, name) in route.node_ids.iter().zip(&route.steps) {
                let key = (&route.evidence[0].path, route.group, id);
                if names.insert(key, name).is_some_and(|old| old != name) {
                    return false;
                }
            }
        }
        true
    }
}

impl Tradeoff {
    pub(super) fn reason_label(&self) -> &'static str {
        if self.evidence.iter().any(|e| e.label == "背景") { "背景" } else { "理由" }
    }
}

impl Inventory {
    // Never accept a dangling cue or a link to a file outside the sample.
    pub(super) fn context_valid(&self) -> bool {
        let clean =
            |s: &str| s.len() <= 1024 && !s.chars().any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'));
        let cited = |list: &[Citation], kind: &str| {
            (1..=40).contains(&list.len())
                && list.iter().all(|c| {
                    c.kind == kind && self.files.contains_key(&c.path) && c.line.is_some_and(|n| n > 0 && n <= 256 * 1024) && clean(&c.label)
                })
        };
        self.hidden_dispute_files.iter().all(|path| self.files.contains_key(path))
            && self.context.notes.len() <= 32
            && self.context.notes.iter().all(|n| {
                cited(std::slice::from_ref(&n.source), "document")
                    && self.context.routes.iter().any(|r| {
                        if r.channel == "diagram" {
                            r.evidence.first().is_some_and(|e| e.path == n.source.path) && r.steps.contains(&n.subject)
                        } else {
                            r.title == n.subject
                        }
                    })
            })
            && self.context.routes.len() <= 24
            && self.context.choices.len() <= 10
            && self.context.routes.iter().all(|r| {
                !r.title.is_empty()
                    && clean(&r.title)
                    && (2..=13).contains(&r.steps.len())
                    && r.steps.len() == r.messages.len() + 1
                    && r.steps.iter().all(|s| !s.is_empty() && clean(s))
                    && r.messages.iter().all(|s| clean(s))
                    && match r.channel.as_str() {
                        "diagram" => {
                            r.group > 0
                                && (r.node_ids.is_empty()
                                    || r.node_ids.len() == r.steps.len() && r.node_ids.iter().all(|id| (1..=128).contains(id)))
                                && cited(&r.evidence, "document")
                                && r.evidence.iter().all(|e| e.path == r.evidence[0].path)
                        }
                        "ipc" | "http" => {
                            r.group == 0
                                && r.node_ids.is_empty()
                                && r.steps.len() == 2
                                && r.steps[0] != r.steps[1]
                                && r.evidence.len() >= 2
                                && cited(&r.evidence, "implementation")
                                && r.steps.iter().zip(&r.evidence).all(|(path, e)| path == &e.path)
                        }
                        _ => false,
                    }
            })
            && self.context.consistent_nodes()
            && self.context.choices.iter().all(|d| {
                !d.decision.is_empty()
                    && (!d.cost.is_empty() || !d.reason.is_empty())
                    && [&d.title, &d.decision, &d.cost, &d.alternative, &d.reason].into_iter().all(|s| clean(s))
                    && cited(&d.evidence, "document")
                    && d.evidence.iter().all(|e| e.path == d.evidence[0].path)
            })
    }
}
