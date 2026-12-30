//! Bounded local comparison. Only regular, project-relative source files from
//! the Git change list and same-base manifest rechecks are eligible.
//! No checkouts, external diffs or scripts.
use super::super::git::bounded;
use crate::prelude::*;

const MAX_FILES: usize = 96;
const MAX_BYTES: usize = 256 * 1024;
const TOTAL: usize = 4 * 1024 * 1024;

records! {value pub(crate) struct Pair { pub path: String, pub old: String, pub new: String } }

queries! {
    safe_part(s: &str) -> bool = !matches!(s, "" | "." | "..") && !s.eq_ignore_ascii_case(".git")
        && !s.to_ascii_lowercase().starts_with(".env");
    pub(super) displayable(path: &str) -> bool = path.len() <= 384 && !path.contains(['\\', ':', '"'])
        && !path.chars().any(|c| c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        && path.split('/').all(safe_part);
}

fn priority(path: &str) -> Option<u8> {
    let lower = path.to_ascii_lowercase();
    return_if!(!displayable(path) || contains_any(&lower, &[".min.", ".generated.", "node_modules/"]), None);
    return_if!(super::observations::publish_rule(path).is_some(), Some(1));
    match lower.rsplit_once('.')?.1 {
        "vue" | "jsx" | "tsx" | "svelte" | "html" => Some(0),
        "yml" | "yaml" if lower.starts_with(".github/workflows/") => Some(2),
        "rs" | "ts" | "js" | "mjs" | "cjs" => Some(3),
        "md" | "rst" | "py" | "go" | "java" | "kt" | "cs" | "rb" | "swift" | "toml" => Some(4),
        _ => None,
    }
}

fn current(project: &str, paths: Vec<String>) -> Option<Vec<Pair>> {
    crate::codex::validate_project(project).ok()?;
    let (root, mut remaining, mut result) = (project::open(project).ok()?, TOTAL, vec![]);
    for path in paths {
        let new = match project::read(&root, &path, MAX_BYTES) {
            Ok(s) => s,
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            Err(_) => continue,
        };
        let Some(left) = remaining.checked_sub(new.len()) else { break };
        remaining = left;
        result.push(Pair { path, new, old: String::new() });
    }
    Some(result)
}

// The batch protocol returns raw blobs, never textconv or a repository's
// clean/smudge filter output. Missing paths are new relative to HEAD.
async fn originals(project: &str, base: &str, files: &[Pair]) -> Option<Vec<u8>> {
    return_if!(!matches!(base.len(), 40 | 64) || !base.bytes().all(|b| b.is_ascii_hexdigit()), None);
    let input: String = files.iter().map(|f| format!("{base}:{}\n", f.path)).collect();
    bounded(project, &["cat-file", "--batch"], input.as_bytes(), TOTAL, 3).await
}

fn decode(mut data: &[u8], files: &mut [Pair]) -> Option<()> {
    for file in files {
        let end = data.iter().position(|b| *b == b'\n')?;
        let header = std::str::from_utf8(&data[..end]).ok()?;
        data = &data[end + 1..];
        if header.ends_with(" missing") {
            continue;
        }
        let len = header.split_once(" blob ")?.1.parse::<usize>().ok()?;
        return_if!(data.get(len) != Some(&b'\n'), None);
        if let Some(old) = std::str::from_utf8(&data[..len]).ok().filter(|s| len <= MAX_BYTES && !s.contains('\0')) {
            file.old = old.to_string();
        } else {
            // An unreadable blob on either side cannot establish an addition or deletion.
            file.path.clear();
        }
        data = &data[len + 1..];
    }
    data.is_empty().then_some(())
}

fn eligible(changes: &ChangeSet) -> Vec<String> {
    changes.files.iter().filter_map(|f| Some((priority(&f.path)?, &f.path))).k_smallest(MAX_FILES).map(|(_, p)| p.clone()).collect()
}

pub(super) async fn load(project: &str, changes: &ChangeSet, checks: &mut BTreeMap<String, bool>) -> Option<Vec<Pair>> {
    return_if!(checks.is_empty() && (changes.files.is_empty() || changes.formatting_only), Some(vec![]));
    checks.retain(|path, _| priority(path) == Some(1));
    let mut paths = eligible(changes);
    // Never displace a changed file. An unreported path alone is no proof.
    let primary = changes.files.iter().map(|f| f.path.as_str()).collect::<HashSet<_>>();
    paths.extend(checks.keys().filter(|p| !primary.contains(p.as_str())).take(MAX_FILES.saturating_sub(paths.len())).cloned());
    let owned = project.to_owned();
    let mut files = spawn_blocking(move || current(&owned, paths)).await.ok()??;
    when!(let Some(base) = changes.base_ref.as_ref().filter(|_| !files.is_empty()) => decode(&originals(project, base, &files).await?, &mut files)?);
    files.retain(|f| {
        if f.path.is_empty() {
            return false;
        }
        when!(let Some(done) = checks.get_mut(&f.path) =>
            *done = !f.old.is_empty() && f.old.replace("\r\n", "\n") == f.new.replace("\r\n", "\n"));
        primary.contains(f.path.as_str()) && !changes.formatting_only && f.old != f.new
    });
    Some(files)
}

/// Read two committed trees without checking out either version.
pub(super) async fn history(project: &str, changes: &ChangeSet) -> Option<Vec<Pair>> {
    let mut files = eligible(changes).into_iter().map(|path| Pair { path, old: String::new(), new: String::new() }).collect::<Vec<_>>();
    return_if!(files.is_empty(), Some(files));
    let after = originals(project, changes.head_ref.as_deref()?, &files).await?;
    decode(&after, &mut files)?;
    files.retain(|f| !f.path.is_empty());
    return_if!(files.is_empty(), Some(files));
    for file in &mut files {
        std::mem::swap(&mut file.old, &mut file.new);
    }
    if let Some(base) = changes.base_ref.as_ref() {
        let before = originals(project, base, &files).await?;
        decode(&before, &mut files)?;
    }
    files.retain(|f| !f.path.is_empty() && f.old != f.new);
    Some(files)
}

/// Reopen only paths already checked on this turn. Reject a changed working
/// copy rather than attaching today's text to an older conversation.
pub(crate) async fn revisit(project: &str, batch: &super::Batch) -> Vec<Pair> {
    let proofs = batch
        .files
        .iter()
        .filter(|f| f.before.is_some() && f.after.is_some() && f.before != f.after && super::visible(&f.path))
        .take(24)
        .map(|f| (f.path.as_str(), f))
        .collect::<BTreeMap<_, _>>();
    if proofs.is_empty() || crate::codex::validate_project(project).is_err() {
        return vec![];
    }
    let changes = ChangeSet {
        files: proofs.keys().map(|p| FileChange { path: (*p).into(), ..Default::default() }).collect(),
        base_ref: batch.base.clone(),
        head_ref: batch.range.as_ref().map(|r| r.head.clone()),
        ..Default::default()
    };
    let pairs = if changes.head_ref.is_some() { history(project, &changes).await } else { load(project, &changes, &mut BTreeMap::new()).await };
    pairs
        .unwrap_or_default()
        .into_iter()
        .filter(|p| {
            proofs.get(p.path.as_str()).is_some_and(|f| {
                f.before.as_ref() == Some(&super::fingerprint(&p.old)) && f.after.as_ref() == Some(&super::fingerprint(&p.new))
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_selection_matches_full_priority_order_even_at_the_cutoff() {
        let file = |path| FileChange { path, ..Default::default() };
        let mut changes = ChangeSet::default();
        let names = [
            "view.vue",
            "package.json",
            "Cargo.toml",
            "action.rs",
            "module.ts",
            "unused.png",
            "view.min.js",
            "node_modules/other.js",
            "bad/.env/x.ts",
            "../escape.rs",
            "work.generated.ts",
            "card.tsx",
        ];
        for i in 0..4096 {
            let path = match i % 16 {
                0 => format!(".github/workflows/check-{i:04}.yml"),
                1 => "duplicate.rs".into(),
                n => format!("src/{:04}/{}", 4096 - i, names[n % names.len()]),
            };
            changes.files.push(file(path));
            if matches!(i, 0 | 1 | 94..=98 | 191..=195 | 255 | 511 | 2047 | 4095) {
                let mut all = changes.files.iter().filter_map(|f| Some((priority(&f.path)?, f.path.clone()))).collect_vec();
                all.sort();
                let expected = all.into_iter().take(MAX_FILES).map(|(_, path)| path).collect_vec();
                assert_eq!(eligible(&changes), expected);
                changes.files.reverse();
                assert_eq!(eligible(&changes), expected);
            }
        }
    }
}
