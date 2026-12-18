//! Bounded local comparison. Only regular, project-relative source files from
//! the Git change list are eligible. No checkouts, external diffs or scripts.
use super::super::{git::git_command, ChangeSet};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions};
use std::io::{self, Read};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const MAX_FILES: usize = 96;
const MAX_BYTES: usize = 256 * 1024;
const TOTAL: usize = 4 * 1024 * 1024;

pub(super) struct Pair {
    pub path: String,
    pub old: String,
    pub new: String,
}

pub(super) fn displayable(path: &str) -> bool {
    path.len() <= 384
        && !path.contains(['\\', ':', '"'])
        && !path.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        && !path.split('/').any(|s| {
            matches!(s, "" | "." | "..")
                || s.eq_ignore_ascii_case(".git")
                || s.to_ascii_lowercase().starts_with(".env")
        })
}

fn priority(path: &str) -> Option<u8> {
    let lower = path.to_ascii_lowercase();
    if !displayable(path)
        || lower.contains(".min.")
        || lower.contains(".generated.")
        || lower.contains("node_modules/")
    {
        return None;
    }
    let file = path.rsplit('/').next()?;
    if matches!(file, "Cargo.toml" | "package.json") {
        return Some(1);
    }
    match lower.rsplit_once('.')?.1 {
        "vue" | "jsx" | "tsx" | "svelte" | "html" => Some(0),
        "yml" | "yaml" if lower.starts_with(".github/workflows/") => Some(2),
        "rs" | "ts" | "js" | "mjs" | "cjs" => Some(3),
        _ => None,
    }
}

fn read(root: &Dir, path: &str) -> Option<String> {
    let mut dir = root.try_clone().ok()?;
    let mut parts = path.split('/').peekable();
    while let Some(name) = parts.next() {
        if parts.peek().is_some() {
            match dir.open_dir_nofollow(name) {
                Ok(child) => dir = child,
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Some(String::new()),
                Err(_) => return None,
            }
            // Do not descend into nested checkouts or submodules.
            if dir.symlink_metadata(".git").is_ok() {
                return None;
            }
            continue;
        }
        let meta = match dir.symlink_metadata(name) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Some(String::new()),
            Err(_) => return None,
        };
        if !meta.is_file() || meta.len() > MAX_BYTES as u64 {
            return None;
        }
        let mut options = OpenOptions::new();
        options.read(true).follow(FollowSymlinks::No);
        let f = dir.open_with(name, &options).ok()?;
        if !f.metadata().ok()?.is_file() {
            return None;
        }
        let mut value = String::new();
        f.take((MAX_BYTES + 1) as u64)
            .read_to_string(&mut value)
            .ok()?;
        return (value.len() <= MAX_BYTES && !value.contains('\0')).then_some(value);
    }
    None
}

fn current(project: &str, paths: Vec<String>) -> Option<Vec<Pair>> {
    crate::codex::validate_project(project).ok()?;
    let root = Dir::open_ambient_dir(project, cap_std::ambient_authority()).ok()?;
    let mut remaining = TOTAL;
    let mut result = vec![];
    for path in paths {
        let Some(new) = read(&root, &path) else {
            continue;
        };
        if new.len() > remaining {
            break;
        }
        remaining -= new.len();
        result.push(Pair {
            path,
            new,
            old: String::new(),
        });
    }
    Some(result)
}

// The batch protocol returns raw blobs, never textconv or a repository's
// clean/smudge filter output. Missing paths are new relative to HEAD.
async fn originals(project: &str, base: &str, files: &[Pair]) -> Option<Vec<u8>> {
    if !matches!(base.len(), 40 | 64) || !base.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let input: String = files
        .iter()
        .map(|f| format!("{base}:{}\n", f.path))
        .collect();
    let mut child = git_command(project, &["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take()?;
    let mut out = child.stdout.take()?.take((TOTAL + 1) as u64);
    let mut buf = Vec::new();
    let write = async move { stdin.write_all(input.as_bytes()).await };
    tokio::try_join!(write, out.read_to_end(&mut buf)).ok()?;
    if buf.len() > TOTAL || !child.wait().await.ok()?.success() {
        return None;
    }
    Some(buf)
}

fn decode(mut data: &[u8], files: &mut [Pair]) -> Option<()> {
    for file in files {
        let end = data.iter().position(|b| *b == b'\n')?;
        let header = std::str::from_utf8(&data[..end]).ok()?;
        data = &data[end + 1..];
        if header.ends_with(" missing") {
            continue;
        }
        let (_, len) = header.split_once(" blob ")?;
        let len = len.parse::<usize>().ok()?;
        if data.get(len) != Some(&b'\n') {
            return None;
        }
        let content = &data[..len];
        if let Some(old) = std::str::from_utf8(content)
            .ok()
            .filter(|s| len <= MAX_BYTES && !s.contains('\0'))
        {
            file.old = old.to_string();
        } else {
            file.new.clear(); // Unreadable before-image cannot prove an addition.
        }
        data = &data[len + 1..];
    }
    data.is_empty().then_some(())
}

fn eligible(changes: &ChangeSet) -> Vec<String> {
    let mut paths: Vec<_> = changes
        .files
        .iter()
        .filter_map(|f| Some((priority(&f.path)?, f.path.clone())))
        .collect();
    paths.sort();
    paths.into_iter().take(MAX_FILES).map(|(_, p)| p).collect()
}

pub(super) async fn load(project: &str, changes: &ChangeSet) -> Option<Vec<Pair>> {
    let paths = eligible(changes);
    let owned = project.to_owned();
    let mut files = tauri::async_runtime::spawn_blocking(move || current(&owned, paths))
        .await
        .ok()??;
    if !files.is_empty() {
        if let Some(base) = &changes.base_ref {
            let blob =
                tokio::time::timeout(Duration::from_secs(3), originals(project, base, &files))
                    .await
                    .ok()??;
            decode(&blob, &mut files)?;
        }
    }
    files.retain(|f| f.old != f.new);
    Some(files)
}

/// Read two committed trees for the opt-in replay, without a checkout or any
/// access to the user's working tree contents.
#[cfg(test)]
pub(super) async fn history(project: &str, changes: &ChangeSet) -> Option<Vec<Pair>> {
    let mut files = eligible(changes)
        .into_iter()
        .map(|path| Pair {
            path,
            old: String::new(),
            new: String::new(),
        })
        .collect::<Vec<_>>();
    if files.is_empty() {
        return Some(files);
    }
    let after = originals(project, changes.head_ref.as_deref()?, &files).await?;
    decode(&after, &mut files)?;
    for file in &mut files {
        std::mem::swap(&mut file.old, &mut file.new);
    }
    if let Some(base) = changes.base_ref.as_ref() {
        let before = originals(project, base, &files).await?;
        decode(&before, &mut files)?;
    }
    files.retain(|f| f.old != f.new);
    Some(files)
}
