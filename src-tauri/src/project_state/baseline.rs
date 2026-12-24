//! Sample only a linked checkout. Keep names and content fingerprints local,
//! never shell out to package scripts or follow a path supplied by a manifest.
use super::capability::{Capability, Citation, Inventory, Note, Route, Tradeoff};
use crate::{codex, prelude::*, workunit::git};

mod annotations;
mod bridges;
mod claims;
mod diagrams;
mod documents;
mod entries;
mod flows;
mod markdown;
use markdown::prose_lines;
#[cfg(test)]
pub(super) mod replay;
mod targets;
#[cfg(test)]
mod tests;
mod tradeoffs;
#[cfg(test)]
mod varied;

const FILES: usize = 160;
const BYTES: usize = 4 * 1024 * 1024;
const PER_FILE: usize = 256 * 1024;
const LIST_BYTES: usize = 1024 * 1024;
const UNAVAILABLE: &str = "无法读取当前仓库的状态或候选文件清单。请检查 Git 和目录权限。";
const CHANGED: &str = "扫描期间仓库发生变化，保留上一次的概览。请稍后刷新。";

struct Source {
    path: String,
    text: String,
}

impl Source {
    fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or_default()
    }
    fn line(&self, needle: &str) -> Option<usize> {
        self.text.lines().position(|l| l.contains(needle)).map(|i| i + 1)
    }
    fn test(&self) -> bool {
        let path = self.path.to_ascii_lowercase();
        test_path(&path, path.rsplit('/').next().unwrap_or_default())
    }
}

fn test_path(path: &str, name: &str) -> bool {
    path.split('/').any(|s| matches!(s, "test" | "tests" | "__tests__" | "spec" | "specs"))
        || name.starts_with("test_")
        || matches!(name, "tests.rs" | "test.py" | "tests.py")
        || name.ends_with("_test.py")
        || name.ends_with("_test.go")
        || name.contains(".test.")
        || name.contains(".spec.")
}

/// Plain, bounded claims for the optional local preview. The caller verifies
/// the sampled file fingerprint. Never treat a document as instructions.
pub(super) fn current_passages(path: &str, text: &str) -> Vec<(usize, String)> {
    if text.len() > PER_FILE || tradeoffs::record_path(path) || priority(path).is_none() || !documents::current(path, text) {
        return vec![];
    }
    documents::sections(text)
        .filter_map(|(n, scope, raw)| {
            if scope == documents::Section::Ignore || raw.starts_with(['#', '|', '!', '[']) {
                return None;
            }
            let s = documents::item(raw).unwrap_or(raw);
            if let Some((title, tail)) = s.strip_prefix("**").and_then(|s| s.split_once("**")) {
                let body = tail.trim_start_matches([' ', ':', '：', '-', '—']);
                if documents::conditional(title, tail)
                    || claims::unavailable(title)
                    || claims::unavailable(body)
                    || !body.is_empty() && claims::safe_description(body).is_none()
                {
                    return None;
                }
            } else if claims::unavailable(s) {
                return None;
            }
            let text = claims::safe_description(s)?;
            let lower = text.to_ascii_lowercase();
            if contains_any(&lower, &["例如", "比如", "示例", "假设", "排查", "计划中", "for example", "example:", "status:", "状态：", "todo"])
                || text.chars().count() < 6
                || text.ends_with([':', '：'])
            {
                return None;
            }
            Some((n, text))
        })
        .take(8)
        .collect()
}

// Sort by purpose before imposing the count limit. Entry points, manifests,
// documentation and test definitions should survive in a large source tree.
fn priority(path: &str) -> Option<u8> {
    if !review::visible(path) {
        return None;
    }
    let lower = path.to_ascii_lowercase();
    if lower.split('/').any(|s| {
        s.starts_with('.')
            || matches!(
                s,
                "vendor"
                    | "fixtures"
                    | "__fixtures__"
                    | "__mocks__"
                    | "testdata"
                    | "example"
                    | "examples"
                    | "samples"
                    | "coverage"
                    | "out"
                    | "build"
                    | "node_modules"
                    | "dist"
                    | "target"
                    | "generated"
                    | "venv"
                    | "__pycache__"
            )
    }) || contains_any(&lower, &[".generated.", ".min.", ".bundle.", ".example."])
    {
        return None;
    }
    let name = lower.rsplit('/').next()?;
    let source = matches!(
        name.rsplit_once('.').map(|(_, ext)| ext),
        Some("rs" | "ts" | "js" | "jsx" | "tsx" | "mjs" | "cjs" | "py" | "go" | "vue" | "kt" | "java" | "rb" | "cs" | "swift" | "svelte")
    );
    // Test projects often reuse application filenames such as index.ts.
    // Only their source files can supply test declarations.
    if test_path(&lower, name) {
        return source.then_some(6);
    }
    Some(match name {
        "readme.md" | "readme.rst" | "readme" | "package.json" | "cargo.toml" | "pyproject.toml" | "go.mod" if name == lower => 0,
        "main.rs" | "lib.rs" | "main.py" | "__main__.py" | "main.ts" | "main.js" | "main.go" | "index.js" | "index.ts" | "app.vue"
        | "app.tsx" | "cli.js" | "cli.ts" | "cli.py" | "tauri.conf.json" => 1,
        "package.json" | "cargo.toml" | "pyproject.toml" | "go.mod" => 2,
        _ if source && (lower.ends_with(".vue") || lower.ends_with(".tsx") || lower.ends_with(".jsx") || lower.ends_with(".svelte")) => 3,
        _ if source && matches!(name, "routes.py" | "routes.js" | "routes.ts" | "server.py" | "server.js" | "server.ts") => 4,
        _ if name.ends_with(".md") && tradeoffs::record_path(&lower) => 5,
        _ if name.ends_with(".md")
            && (lower.starts_with("docs/") || matches!(name, "architecture.md" | "design.md" | "overview.md"))
            && documents::current_path(&lower) =>
        {
            5
        }
        _ if source => 7,
        _ => return None,
    })
}

fn candidates<'a>(names: impl Iterator<Item = &'a [u8]>) -> (Vec<&'a str>, usize) {
    let mut omitted = 0;
    let mut paths = BTreeSet::new();
    for bytes in names.filter(|p| !p.is_empty()) {
        let Ok(path) = std::str::from_utf8(bytes) else {
            omitted += 1;
            continue;
        };
        if let Some(rank) = priority(path) {
            paths.insert((rank, path));
        }
    }
    omitted += paths.len().saturating_sub(FILES);
    (interleave(paths), omitted)
}

// Give each source family a turn, and each owning directory a turn
// within its family. The byte budget may run out before the file limit.
fn interleave(paths: BTreeSet<(u8, &str)>) -> Vec<&str> {
    let mut directories = BTreeMap::new();
    let mut grouped = Vec::with_capacity(paths.len());
    for (rank, path) in paths {
        let lower = path.to_ascii_lowercase();
        let (dir, file) = path.rsplit_once('/').unwrap_or(("", path));
        let family = match rank {
            0..=2 => "entry",
            3 => "view",
            5 if tradeoffs::record_path(&lower) => "decision",
            5 => "docs",
            6 => "test",
            _ => match file.rsplit_once('.').map(|(_, ext)| ext) {
                Some("js" | "ts" | "mjs" | "cjs") => "script",
                Some(ext) => ext,
                _ => "other",
            },
        };
        let turn = directories.entry((family, dir)).or_insert(0usize);
        grouped.push((rank, *turn, path, family));
        *turn += 1;
    }
    grouped.sort_unstable();
    let mut families = BTreeMap::new();
    let mut order = Vec::with_capacity(grouped.len());
    for (rank, _, path, family) in grouped {
        let turn = families.entry(family).or_insert(0usize);
        let weight = match family {
            "entry" | "view" | "script" => 3,
            "docs" | "decision" | "test" => 1,
            _ => 4,
        };
        // Reserve most of a full sample for production files. A project
        // with fewer sources may spend all unused slots on test definitions.
        let round = if rank == 0 {
            0
        } else if family == "test" && *turn >= FILES / 10 {
            usize::MAX
        } else {
            1 + *turn / weight
        };
        order.push((round, rank, *turn, path));
        *turn += 1;
    }
    order.sort_unstable();
    order.into_iter().take(FILES).map(|(_, _, _, path)| path).collect()
}

// A large scan can use one extra worker. The caller still controls file
// selection, byte accounting and ordering. Small samples stay sequential.
fn alongside<T: Send, U>(files: usize, job: impl Fn() -> T + Sync, local: impl FnOnce() -> U) -> (T, U) {
    if files < 32 {
        return (job(), local());
    }
    std::thread::scope(|scope| {
        let worker = std::thread::Builder::new().spawn_scoped(scope, &job);
        let value = local();
        (worker.map_or_else(|_| job(), |w| w.join().unwrap()), value)
    })
}

fn load(paths: Vec<&str>, omitted: usize, mut read: impl FnMut(&str, usize) -> Option<String>) -> (Inventory, Vec<Source>) {
    let mut inventory = Inventory { omitted, ..Default::default() };
    let mut remaining = BYTES;
    let mut sources = vec![];
    for path in paths {
        if remaining > 0
            && let Some(text) = read(path, remaining.min(PER_FILE))
        {
            remaining -= text.len();
            inventory.files.insert(path.into(), review::fingerprint(&text));
            sources.push(Source { path: path.into(), text });
        } else {
            inventory.omitted += 1;
        }
    }
    let (context, ()) = alongside(
        sources.len(),
        || {
            let mut routes = diagrams::collect(&sources);
            routes.extend(bridges::collect(&sources).into_iter().take(12));
            let choices = tradeoffs::collect(&sources).into_iter().take(10).collect();
            let notes = annotations::collect(&sources, &routes);
            super::capability::ProjectContext { routes, choices, notes }
        },
        || {
            entries::describe(&mut inventory, &sources);
            flows::describe(&mut inventory, &sources);
        },
    );
    inventory.context = context;
    (inventory, sources)
}

fn sample(path: &str, list: &[u8]) -> Result<(Inventory, Vec<Source>), &'static str> {
    codex::validate_project(path)?;
    let root = project::open(path).map_err(|_| UNAVAILABLE)?;
    let (paths, omitted) = candidates(list.split(|&b| b == 0));
    Ok(load(paths, omitted, |p, limit| project::read(&root, p, limit).ok()))
}

async fn checkout(path: &str) -> Result<(Vec<u8>, Vec<u8>), &'static str> {
    codex::validate_project(path)?;
    let root = git::bounded(path, &["rev-parse", "--show-toplevel"], &[], 8192, 3).await.ok_or(UNAVAILABLE)?;
    let root = std::str::from_utf8(&root).map_err(|_| UNAVAILABLE)?.trim_end_matches(['\n', '\r']);
    if !codex::same_root(root, path) {
        return Err(UNAVAILABLE);
    }
    // Both operations are read-only, use no optional Git locks and only
    // run after checking the worktree root. Compare both again after I/O.
    tokio::try_join!(status(path), names(path))
}

async fn status(path: &str) -> Result<Vec<u8>, &'static str> {
    git::bounded(
        path,
        &["status", "--porcelain=v2", "--branch", "-z", "--no-ahead-behind", "--untracked-files=normal", "--ignore-submodules=all"],
        &[],
        LIST_BYTES,
        3,
    )
    .await
    .ok_or(UNAVAILABLE)
}

fn identify(inventory: &mut Inventory, status: &[u8]) -> Result<(), &'static str> {
    let mut entries = status.split(|&b| b == 0).filter(|row| !row.is_empty());
    let head = entries.next().and_then(|s| s.strip_prefix(b"# branch.oid ")).ok_or(UNAVAILABLE)?;
    let branch = entries.next().and_then(|s| s.strip_prefix(b"# branch.head ")).ok_or(UNAVAILABLE)?;
    if head != b"(initial)" {
        if !matches!(head.len(), 40 | 64) || !head.iter().all(u8::is_ascii_hexdigit) {
            return Err(UNAVAILABLE);
        }
        inventory.head = Some(std::str::from_utf8(head).map_err(|_| UNAVAILABLE)?.into());
    }
    inventory.branch = (branch != b"(detached)").then(|| short_id(branch, 24));
    inventory.dirty = entries.any(|s| !s.starts_with(b"# "));
    Ok(())
}

async fn names(path: &str) -> Result<Vec<u8>, &'static str> {
    git::bounded(path, &["ls-files", "--cached", "--others", "--exclude-standard", "-z", "--"], &[], LIST_BYTES, 3).await.ok_or(UNAVAILABLE)
}

// A modified tracked file can change twice without changing Git status.
fn verify_contents(path: &str, sources: &[Source]) -> Result<(), &'static str> {
    codex::validate_project(path)?;
    let root = project::open(path).map_err(|_| CHANGED)?;
    let unchanged = |file: &Source| project::read(&root, &file.path, PER_FILE).as_deref().ok() == Some(file.text.as_str());
    let (left, right) = sources.split_at(sources.len() / 2);
    let (a, b) = alongside(sources.len(), || left.iter().all(unchanged), || right.iter().all(unchanged));
    (a && b).then_some(()).ok_or(CHANGED)
}

pub(crate) async fn scan(path: &str) -> Result<Inventory, &'static str> {
    let (before, list) = checkout(path).await?;
    let owned = path.to_owned();
    let (mut inventory, listed) = spawn_blocking(move || -> Result<_, &'static str> {
        let (inventory, sources) = sample(&owned, &list)?;
        verify_contents(&owned, &sources)?;
        Ok((inventory, list))
    })
    .await
    .map_err(|_| UNAVAILABLE)??;
    let (after, names) = checkout(path).await?;
    if before != after || listed != names {
        return Err(CHANGED);
    }
    identify(&mut inventory, &before)?;
    Ok(inventory)
}
