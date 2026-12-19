//! Filesystem discovery and cursor ownership. Callers provide the sessions
//! directory on every poll. Discovery never follows links below that directory.
use crate::rollout::{Cursor, Poll};
use crate::{Batch, Phase};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::{fs, io};

/// Compare a rollout's cwd to the host's selected project without opening
/// the candidate. The host validates and canonicalizes the granted root.
pub fn same_root(candidate: &str, project: &str) -> bool {
    #[cfg(windows)]
    {
        fn clean(path: &str) -> String {
            let path = path.trim_start_matches(r"\\?\").trim();
            let parts = path.split(['/', '\\']).filter(|s| !s.is_empty()).collect::<Vec<_>>();
            let prefix = if path.starts_with(['/', '\\']) { "/" } else { "" };
            format!("{prefix}{}", parts.join("/"))
        }
        clean(candidate).eq_ignore_ascii_case(&clean(project))
    }
    #[cfg(not(windows))]
    {
        Path::new(candidate) == Path::new(project)
    }
}

fn linked(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        meta.is_symlink()
    }
}

// Resumed threads continue writing in their original date directory. Only
// discover sessions/YYYY/MM/DD/rollout-*.jsonl. Failed enumeration must not
// make an active turn appear to have been archived.
fn discover(dir: &Path, depth: usize, files: &mut BTreeSet<PathBuf>) -> io::Result<bool> {
    if linked(&dir.symlink_metadata()?) {
        // The supplied root must be real. Linked descendants are out of scope.
        return if depth == 0 { Err(io::ErrorKind::InvalidInput.into()) } else { Ok(true) };
    }
    let mut complete = true;
    for entry in fs::read_dir(dir)? {
        let Ok(entry) = entry else {
            complete = false;
            continue;
        };
        let Ok(name) = entry.file_name().into_string() else { continue };
        let Ok(kind) = entry.file_type() else {
            complete = false;
            continue;
        };
        if depth == 3 && kind.is_file() && name.starts_with("rollout-") && name.ends_with(".jsonl") {
            files.insert(entry.path());
        } else if depth < 3 && kind.is_dir() && name.len() == [4, 2, 2][depth] && name.bytes().all(|c| c.is_ascii_digit()) {
            complete &= discover(&entry.path(), depth + 1, files).unwrap_or(false);
        }
    }
    Ok(complete)
}

/// A single selected project and opt-in time. Replace this object when the
/// project or grant changes. Each observer only stores metadata and offsets.
pub struct Observer {
    project: String,
    since: i64,
    show_all: bool,
    show_names: bool,
    files: BTreeMap<PathBuf, Cursor>,
}

impl Observer {
    pub fn new(project: String, since_ms: i64) -> Self {
        Self { project, since: since_ms, show_all: false, show_names: false, files: BTreeMap::new() }
    }

    /// Other projects can expose activity only. Directory basenames require
    /// a second explicit opt-in. Neither setting extends the event grant.
    pub fn set_visibility(&mut self, all: bool, names: bool) {
        let next = (all, all && names);
        if (self.show_all, self.show_names) != next {
            (self.show_all, self.show_names) = next;
            self.files.retain(|_, c| c.is_linked());
        }
    }

    /// Poll a local sessions directory using epoch milliseconds. The batch
    /// owns its data and can safely outlive the observer.
    pub fn poll(&mut self, sessions: &Path, now_ms: i64) -> Batch {
        let mut poll = Poll::new(&self.project, self.since, self.show_all, self.show_names, now_ms);
        let mut discovered = BTreeSet::new();
        if !sessions.is_absolute() || !Path::new(&self.project).is_absolute() {
            poll.activity.phase = Phase::Unavailable;
            return poll.finish(false);
        }
        let mut complete = discover(sessions, 0, &mut discovered).unwrap_or(false);
        if complete {
            self.files.retain(|path, _| discovered.contains(path));
        } else {
            // Keep cursors for temporarily unavailable subtrees. Siblings can
            // still report activity, but missing rows cannot prove archival.
            poll.activity.phase = Phase::Unavailable;
        }
        for path in discovered {
            let cursor = self.files.entry(path.clone()).or_insert(Cursor::New);
            if matches!(cursor, Cursor::Other) {
                continue;
            }
            let Ok(meta) = path.symlink_metadata() else {
                complete = false;
                poll.activity.phase = Phase::Unavailable;
                continue;
            };
            if !meta.is_file() || linked(&meta) {
                self.files.remove(&path);
                continue;
            }
            match cursor.poll(&path, &meta, &mut poll) {
                Ok(read) => complete &= read,
                Err(_) => {
                    complete = false;
                    poll.activity.phase = Phase::Unavailable;
                }
            }
        }
        poll.finish(complete)
    }
}
