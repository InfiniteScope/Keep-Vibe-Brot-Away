//! First-parent facts for a linked checkout. A subject is a claim made in a
//! commit, never evidence of an executed test or a confirmed decision.
use crate::{codex, prelude::*, workunit::git};

mod summary;
pub(crate) use summary::{present, states_reason};

#[cfg(test)]
mod tests;

const LIMIT: usize = 24;
const PATHS: usize = 24;
const UNAVAILABLE: &str = "无法完整读取本机提交历史，暂不推断近期变化。";
const CHANGED: &str = "读取历史时仓库版本发生变化，请刷新后重试。";

records! {view derive(Clone,Debug,Default)
    pub(crate) struct History { pub commits:Vec<Commit>,pub truncated:bool,pub shallow:bool }
    pub(crate) struct Commit { pub id:String,pub at:i64,pub subject:String,pub paths:Vec<String>,pub omitted:usize }
}

fn sensitive(text: &str) -> bool {
    text.chars().any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{fffd}'))
        || contains_any(
            &text.to_ascii_lowercase(),
            &[
                "secret",
                "password",
                "token",
                "bearer ",
                "sk-",
                "ghp_",
                "github_pat_",
                "credential",
                "api-key",
                "api_key",
                "apikey",
                "private key",
                "authorization:",
                "access_key",
                "glpat-",
                "xoxb-",
                "密钥",
                "密码",
                "私钥",
                "令牌",
                "口令",
            ],
        )
        || text.split(|c: char| !c.is_ascii_alphanumeric()).any(|s| s.len() > 32 || s.bytes().filter(u8::is_ascii_digit).count() > 8)
}

fn subject(raw: &[u8]) -> String {
    let Ok(s) = std::str::from_utf8(raw) else { return String::new() };
    if s.len() > 720
        || s.chars().count() > 180
        || s.contains(['@', '=', '\\', '<', '>', '$', '\x60'])
        || contains_any(s, &["://", " /", "~/", "&&"])
        || s.starts_with('/')
        || sensitive(s)
    {
        return String::new();
    }
    s.trim().into()
}

fn visible(bytes: &[u8]) -> Option<&str> {
    let name = std::str::from_utf8(bytes).ok()?;
    let lower = name.to_ascii_lowercase();
    (review::visible(name)
        && !sensitive(name)
        && !name.contains('@')
        && !lower.split('/').any(|s| matches!(s, ".ssh" | ".npmrc" | ".netrc" | "id_rsa" | "id_ed25519" | ".aws"))
        && ![".pem", ".key", ".pfx", ".p12"].iter().any(|suffix| lower.ends_with(suffix)))
    .then_some(name)
}

fn oid(id: &str) -> bool {
    matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit())
}

// Git -z separates both metadata and paths with NUL. An empty field marks
// the next header; the first path has one Git-inserted newline. File names
// are never split on whitespace, tabs, quotes or untrusted line endings.
fn parse(raw: &[u8], head: &str, shallow: bool) -> Option<History> {
    let mut fields = raw.strip_suffix(&[0])?.split(|&b| b == 0).peekable();
    let mut expected = head;
    let mut history = History { shallow, ..Default::default() };
    while let Some(marker) = fields.next() {
        if !marker.is_empty() {
            return None;
        }
        let id = std::str::from_utf8(fields.next()?).ok()?;
        if id != expected || !oid(id) {
            return None;
        }
        if history.commits.len() == LIMIT {
            history.truncated = true;
            return Some(history);
        }
        let at = std::str::from_utf8(fields.next()?).ok()?.parse().ok()?;
        if !(0..=253402214399).contains(&at) {
            return None;
        }
        let parents = std::str::from_utf8(fields.next()?).ok()?;
        expected = parents.split_ascii_whitespace().next().unwrap_or("");
        let mut commit = Commit { id: id.to_owned(), at, subject: subject(fields.next()?), ..Default::default() };
        // A shallow boundary can look like a root. Never attribute the entire
        // tree to that commit when its parent is unavailable.
        let boundary = shallow && expected.is_empty();
        let mut first = true;
        while fields.peek().is_some_and(|s| !s.is_empty()) {
            let mut path = fields.next()?;
            if first {
                path = path.strip_prefix(b"\n")?;
                first = false
            }
            if !boundary
                && commit.paths.len() < PATHS
                && let Some(safe) = visible(path)
            {
                commit.paths.push(safe.to_owned());
            } else {
                commit.omitted += 1
            }
        }
        history.commits.push(commit);
    }
    (expected.is_empty() && !history.commits.is_empty()).then_some(history)
}

async fn tip(path: &str) -> Result<(String, bool), &'static str> {
    codex::validate_project(path)?;
    let raw = git::bounded(
        path,
        &["--no-replace-objects", "rev-parse", "--show-toplevel", "--is-shallow-repository", "--verify", "HEAD"],
        &[],
        8192,
        2,
    )
    .await
    .ok_or(UNAVAILABLE)?;
    let mut lines = std::str::from_utf8(&raw).map_err(|_| UNAVAILABLE)?.lines();
    let root = lines.next().ok_or(UNAVAILABLE)?;
    let shallow = lines.next().and_then(|s| s.parse().ok()).ok_or(UNAVAILABLE)?;
    let head = lines.next().filter(|s| oid(s)).ok_or(UNAVAILABLE)?;
    if !codex::same_root(root, path) || lines.next().is_some() {
        return Err(CHANGED);
    }
    Ok((head.into(), shallow))
}

// Read Git history while sampling the workspace. Only finish() can release
// it, after comparing both the sampled commit and the final checkout.
pub(super) struct Pending<'a> {
    path: &'a str,
    result: Result<History, &'static str>,
}

impl<'a> Pending<'a> {
    pub(super) async fn read(path: &'a str) -> Self {
        Self { path, result: collect(path).await }
    }

    pub(super) async fn finish(self, expected: &str) -> Result<History, &'static str> {
        let history = self.result?;
        if history.commits.first().is_none_or(|c| c.id != expected) {
            return Err(CHANGED);
        }
        let (head, shallow) = tip(self.path).await?;
        if head != expected || history.shallow != shallow {
            return Err(CHANGED);
        }
        Ok(history)
    }
}

async fn collect(path: &str) -> Result<History, &'static str> {
    let (head, shallow) = tip(path).await?;
    // No rename similarity search: show both paths for moves, without loading
    // blobs. A merge is compared only with its first parent.
    let args = [
        "--no-replace-objects",
        "-c",
        "log.showSignature=false",
        "log",
        "--first-parent",
        "--diff-merges=first-parent",
        "--root",
        "--no-renames",
        "--no-ext-diff",
        "--no-textconv",
        "--no-notes",
        "--no-show-signature",
        "--no-color",
        "--no-decorate",
        "--name-only",
        "-z",
        "--format=%x00%H%x00%ct%x00%P%x00%s",
        &format!("--max-count={}", LIMIT + 1),
        &head,
        "--",
    ];
    let bytes = git::bounded(path, &args, &[], 1024 * 1024, 2).await.ok_or(UNAVAILABLE)?;
    parse(&bytes, &head, shallow).ok_or(UNAVAILABLE)
}
