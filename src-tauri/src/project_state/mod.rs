//! Durable state is committed together with the rolling evidence window.
mod apply;
pub(crate) mod checks;
use crate::prelude::*;

records! { derive(Debug, Default, PartialEq, Eq)
    pub(crate) struct ProjectState {
        pub key: String, pub revision: u64, pub checks: checks::CheckHistory,
        pub covered_since: Option<i64>, pub migrated: bool,
        pub cursor: Option<apply::Through>,
    }
}

impl ProjectState {
    pub fn new(key: &str, revision: u64) -> Self {
        Self { key: key.into(), revision, ..Default::default() }
    }

    pub fn valid(&self, key: &str) -> bool {
        self.key == key
            && self.checks.valid()
            && self.covered_since.is_none_or(|t| (0..=253402214399).contains(&t))
            && self.cursor.as_ref().is_none_or(apply::Through::valid)
    }
}
