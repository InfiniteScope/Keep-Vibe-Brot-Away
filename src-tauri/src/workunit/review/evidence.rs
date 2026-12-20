//! Local evidence is collected before card selection. The two sides of a
//! comparison are fingerprints of the reviewed text, never source code.
use super::*;

const FILES: usize = 128;
const FACTS: usize = 256;

records! { derive(Debug, PartialEq, Eq)
    pub(crate) struct Proof {
        pub path: String, pub before: Option<String>, pub after: Option<String>,
    }
    pub(crate) struct Observation {
        pub id: String, pub item: Item, pub fresh: bool,
    }
    #[derive(Default)] pub(crate) struct Batch {
        pub base: Option<String>, pub range: Option<commits::Range>,
        pub files: Vec<Proof>, pub total: usize, pub skipped: usize,
        pub observations: Vec<Observation>,
    }
}

pub(crate) fn fingerprint(text: &str) -> String {
    short_id(text.replace("\r\n", "\n"), 32)
}

pub(crate) fn visible(path: &str) -> bool {
    files::displayable(path) && !private(path) && !path.split('/').any(|s| matches!(s, "node_modules" | "target" | "dist" | ".kvba"))
}

impl Item {
    /// A change in wording, line number or capture scope does not change
    /// the object being discussed. Script keys distinguish package entries.
    pub(crate) fn fact_id(&self) -> String {
        let paths = self.sources.iter().map(|s| &s.path).collect::<BTreeSet<_>>();
        let keys = self.entries().map(|(_, (key, ..), _)| key).collect::<BTreeSet<_>>();
        let subject = serde_json::to_vec(&(self.kind, paths, keys)).unwrap();
        format!("fact-{}", short_id(subject, 24))
    }

    pub(super) fn presentation_id(&self) -> String {
        let refs = self.sources.iter().map(|s| (&s.path, &s.detail)).collect_vec();
        short_id(serde_json::to_vec(&(self.kind, &self.title, refs)).unwrap(), 24)
    }
}

impl Batch {
    pub(super) fn analyze(changes: &ChangeSet, files: &[Pair], prior: Option<&BTreeSet<String>>) -> Self {
        let mut batch = Self { base: changes.base_ref.clone(), total: changes.files.len(), ..Default::default() };
        let changed = changes.files.iter().map(|f| f.path.as_str()).collect::<BTreeSet<_>>();
        let mut covered = BTreeSet::new();
        for pair in files {
            if !visible(&pair.path) || !changed.contains(pair.path.as_str()) || !covered.insert(pair.path.as_str()) {
                continue;
            }
            batch.files.push(Proof { path: pair.path.clone(), before: Some(fingerprint(&pair.old)), after: Some(fingerprint(&pair.new)) });
        }
        for path in changed {
            if batch.files.len() >= FILES {
                break;
            }
            if !covered.contains(path) && visible(path) {
                batch.files.push(Proof { path: path.into(), before: None, after: None });
            }
        }
        let mut seen = BTreeSet::new();
        for item in observations::summarize(files) {
            if item.sources.is_empty() || !item.sources.iter().all(|s| covered.contains(s.path.as_str())) {
                batch.skipped += 1;
                continue;
            }
            let digest = item.presentation_id();
            if !seen.insert(digest.clone()) {
                continue;
            }
            if batch.observations.len() == FACTS {
                batch.skipped += 1;
                continue;
            }
            let fresh = !prior.is_some_and(|ids| ids.contains(&digest));
            batch.observations.push(Observation { id: item.fact_id(), item, fresh });
        }
        batch
    }

    pub(crate) fn checked(&self) -> impl Iterator<Item = &Observation> {
        let verified = |s: &Source| {
            self.files.iter().any(|p| p.path == s.path && visible(&p.path) && p.before.is_some() && p.after.is_some() && p.before != p.after)
        };
        self.observations.iter().filter(move |o| !o.item.sources.is_empty() && o.item.sources.iter().all(verified) && o.id == o.item.fact_id())
    }

    pub(super) fn page(&self, changes: &ChangeSet, prior: Option<&WorkUnit>, preview: bool) -> Review {
        let allow_lookup = preview && !self.observations.iter().any(|o| o.item.kind.automatic());
        let items = self.checked().filter(|o| allow_lookup || o.item.kind.automatic()).map(|o| o.item.clone()).collect();
        let mut result = compare(changes, prior, items);
        result.page.committed = self.range.clone();
        result
    }
}

impl Review {
    pub(crate) fn workspace_items(&self) -> Vec<&Item> {
        match &self.evidence {
            Some(batch) => batch.checked().filter(|o| o.fresh && o.item.kind.automatic()).map(|o| &o.item).collect(),
            None if self.page.committed.is_none() => self.page.items.iter().collect(),
            _ => vec![],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_limit_and_copy_changes_do_not_erase_or_reidentify_observations() {
        let pairs = (0..9)
            .map(|i| Pair {
                path: format!("apps/{i}/package.json"),
                old: r#"{"name":"app","version":"1.0.0"}"#.into(),
                new: r#"{"name":"app","version":"2.0.0"}"#.into(),
            })
            .collect_vec();
        let changes = ChangeSet {
            files: pairs.iter().map(|f| FileChange { path: f.path.clone(), ..Default::default() }).collect(),
            ..Default::default()
        };
        let mut batch = Batch::analyze(&changes, &pairs, None);
        let mut review = batch.page(&changes, None, false);
        assert_eq!(review.page.items.len(), 6);
        assert_eq!(batch.checked().count(), 9);
        let seventh = &mut batch.observations[6];
        let id = seventh.id.clone();
        seventh.item.title = "不同文案".into();
        seventh.item.sources[0].line = Some(800);
        assert_eq!(id, seventh.item.fact_id());
        review.evidence = Some(batch.clone());
        assert_eq!(review.workspace_items().len(), 9);
        batch.files.remove(6);
        assert!(!batch.checked().any(|o| o.id == id));
    }

    #[test]
    fn ordinary_files_have_coverage_but_cannot_invent_a_behavior_or_expose_private_names() {
        let changes = ChangeSet {
            files: ["README.md", "src/job.py", ".env.local", "secret.ts", "../out.rs"]
                .into_iter()
                .map(|path| FileChange { path: path.into(), ..Default::default() })
                .collect(),
            ..Default::default()
        };
        let batch = Batch::analyze(&changes, &[], None);
        assert_eq!(batch.total, 5);
        assert_eq!(batch.files.len(), 2);
        assert_eq!(batch.checked().count(), 0);
        assert!(batch.page(&changes, None, false).page.items.is_empty());
    }
}
