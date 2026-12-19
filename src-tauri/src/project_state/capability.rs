//! Local evidence for a project at a particular checkout. Declarations and
//! observed entry points never confer a passing result.
use crate::prelude::*;

records! { derive(Debug, Default, PartialEq, Eq)
    pub(crate) struct Inventory {
        pub head: Option<String>, pub branch: Option<String>, pub dirty: bool,
        pub name: String, pub purpose: String,
        pub capabilities: BTreeMap<String, Capability>,
        pub files: BTreeMap<String, String>, pub omitted: usize,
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
