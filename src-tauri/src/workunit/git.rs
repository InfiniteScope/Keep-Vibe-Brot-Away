//! Local, read-only observations at turn end. A dirty tree does not identify its author.
use crate::prelude::*;
use tokio::{process::Command, time::timeout};

type Files = BTreeMap<String, FileChange>;

pub async fn collect(path: &str) -> ChangeSet {
    changes(path, false).await.unwrap_or_else(unavailable)
}

pub(crate) async fn collect_linked(path: &str) -> ChangeSet {
    changes(path, true).await.unwrap_or_else(unavailable)
}

queries! { unavailable(error: String) -> ChangeSet = ChangeSet { collection_error: Some(error), ..Default::default() }; }

async fn changes(path: &str, linked: bool) -> Result<ChangeSet, String> {
    if linked {
        crate::codex::validate_project(path)?;
    }
    let root = revision(path, "--show-toplevel").await?;
    reject_if!(linked && !crate::codex::same_root(&root, path), "无法确认 Git 仓库根目录。".into());
    let (head, mut files) = (revision(&root, "HEAD").await.ok(), Files::new());
    let mut errors = vec![];
    let diffs = match head.as_deref() {
        Some(base) => vec![vec!["--find-renames", base]],
        None => vec![vec!["--cached"], vec![]],
    };
    for flags in diffs {
        match diff(&root, &flags).await {
            Ok(stat) => merge_numstat(&mut files, &stat),
            Err(e) => errors.push(e),
        }
    }
    let tracked = files.len();
    match run_git(&root, &["ls-files", "--others", "--exclude-standard", "-z"]).await {
        Ok(data) => merge_untracked(&mut files, &data),
        Err(e) => errors.push(e),
    }
    let scope = match (errors.is_empty(), files.is_empty()) {
        (true, _) => ChangeScope::WorktreeAtTurnEnd,
        (_, true) => ChangeScope::Unavailable,
        _ => ChangeScope::PartialWorktreeAtTurnEnd,
    };
    let measured = errors.is_empty() && tracked > 0 && tracked == files.len() && files.values().all(|f| f.additions != 0 || f.deletions != 0);
    let formatting_only = match head.as_deref().filter(|_| measured) {
        Some(base) if files.keys().all(|p| p.ends_with(".rs")) => super::layout::check(&root, base).await,
        Some(base) => diff(&root, &["--ignore-blank-lines", "--ignore-space-at-eol", base]).await.is_ok_and(|v| v.is_empty()),
        None => false,
    };
    let (base_ref, files) = (head, files.into_values().collect());
    let collection_error = (!errors.is_empty()).then(|| errors.join("; "));
    Ok(ChangeSet { base_ref, files, formatting_only, scope, collection_error, ..Default::default() })
}

async fn revision(path: &str, target: &str) -> Result<String, String> {
    let args = if target == "HEAD" { &["rev-parse", "--verify", "HEAD"][..] } else { &["rev-parse", target] };
    let data = run_git(path, args).await?;
    let s = std::str::from_utf8(&data).unwrap_or_default().trim_end_matches(['\n', '\r']);
    if s.is_empty() { Err("Git 未返回可识别的路径或版本。".into()) } else { Ok(s.into()) }
}

async fn diff(root: &str, flags: &[&str]) -> Result<Vec<u8>, String> {
    run_git(root, &[&["diff", "--numstat", "--no-ext-diff", "--no-textconv"][..], flags, &["--"]].concat()).await
}

// Desktop launchers can have a different PATH from the terminal. Git for
// Windows registers its install root independently of the shell environment.
#[cfg(windows)]
fn installed_git() -> Option<PathBuf> {
    use winreg::{
        RegKey,
        enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE},
    };
    let roots = [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE].into_iter().filter_map(|hive| {
        RegKey::predef(hive).open_subkey(r"SOFTWARE\GitForWindows").ok()?.get_value::<String, _>("InstallPath").ok().map(PathBuf::from)
    });
    let defaults = [("ProgramFiles", "Git"), ("LOCALAPPDATA", "Programs/Git")];
    let dirs = defaults.into_iter().filter_map(|(key, git)| Some(PathBuf::from(std::env::var_os(key)?).join(git)));
    roots.chain(dirs).filter(|p| p.is_absolute()).map(|p| p.join("cmd/git.exe")).find(|p| p.is_file())
}

pub(crate) fn git_command(project_path: &str, args: &[&str]) -> Command {
    #[cfg(windows)]
    let mut command = quiet(installed_git().unwrap_or_else(|| "git".into()));
    #[cfg(not(windows))]
    let mut command = quiet("git");

    // Only non-interactive local reads; ignore variables inherited from a different checkout.
    command
        .args(["--no-optional-locks", "-c", "core.quotepath=false", "-c", "core.fsmonitor=false", "-C", project_path])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1");
    for key in ["DIR", "WORK_TREE", "COMMON_DIR", "OBJECT_DIRECTORY", "ALTERNATE_OBJECT_DIRECTORIES", "INDEX_FILE"] {
        command.env_remove(format!("GIT_{key}"));
    }
    command
}

/// Test fixtures must not initialize the repository that launched Cargo.
#[cfg(test)]
pub(crate) fn init_fixture(root: &str) {
    let output = git_command(root, &["init", "--quiet", "--template="]).into_std().output().unwrap();
    assert!(output.status.success(), "{output:?}");
}

pub(crate) async fn bounded(root: &str, args: &[&str], input: &[u8], limit: usize, seconds: u64) -> Option<Vec<u8>> {
    capture(git_command(root, args), input, limit, seconds).await.ok()?
}

async fn run_git(project: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    let output = timeout(Duration::from_secs(3), git_command(project, args).output())
        .await
        .map_err(|_| format!("Git 命令超时(3s):{}", args.join(" ")))?
        .map_err(|e| format!("无法执行 Git:{e}"))?;
    return_if!(output.status.success(), Ok(output.stdout));
    let msg = truncate_chars(String::from_utf8_lossy(&output.stderr).trim(), 240);
    Err(format!("Git 命令失败({}):{msg}", output.status.code().unwrap_or(-1)))
}

fn record(files: &mut Files, path: &str, added: u64, removed: u64) {
    return_if!(path.trim().is_empty());
    let entry = files.entry(path.into()).or_insert_with(|| FileChange { path: path.into(), ..Default::default() });
    entry.additions = entry.additions.saturating_add(added);
    entry.deletions = entry.deletions.saturating_add(removed);
}

pub(crate) fn merge_numstat(files: &mut Files, output: &[u8]) {
    for line in String::from_utf8_lossy(output).lines() {
        let Some((a, d, path)) = line.splitn(3, '\t').collect_tuple() else { continue };
        record(files, path, a.parse().unwrap_or(0), d.parse().unwrap_or(0));
    }
}

fn merge_untracked(files: &mut Files, output: &[u8]) {
    String::from_utf8_lossy(output).split('\0').for_each(|p| record(files, p, 0, 0));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_numstat_and_keeps_unicode_paths() {
        let mut files = BTreeMap::new();
        merge_numstat(&mut files, "12\t3\tsrc/入口.rs\n-\t-\tassets/logo.bin\n".as_bytes());
        assert_eq!(files["src/入口.rs"].additions, 12);
        assert_eq!(files["src/入口.rs"].deletions, 3);
        assert_eq!(files["assets/logo.bin"].additions, 0);
    }

    #[test]
    fn merges_untracked_without_shell_parsing() {
        let mut files = BTreeMap::new();
        merge_untracked(&mut files, b"src/file with space.ts\0new.txt\0");
        assert!(files.contains_key("src/file with space.ts"));
        assert!(files.contains_key("new.txt"));
    }

    #[tokio::test]
    async fn non_repository_is_an_explicit_unavailable_state() {
        let temp_path = std::env::temp_dir().to_string_lossy().into_owned();
        let changes = collect(&temp_path).await;
        assert_eq!(changes.scope, ChangeScope::Unavailable);
        assert!(changes.collection_error.is_some());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn installed_git_works_without_the_shell_path() {
        // Portable Git installations without a registry entry use PATH.
        let Some(path) = installed_git() else { return };
        let mut cmd = git_command(".", &["--version"]);
        assert!(path.is_absolute());
        assert_eq!(cmd.as_std().get_program(), path.as_os_str());
        let result = cmd.env_remove("PATH").output().await.unwrap();
        assert!(result.status.success());
        assert!(result.stdout.starts_with(b"git version "));
    }

    #[test]
    fn untracked_spaces_do_not_alias_another_file() {
        let mut files = Files::new();
        merge_numstat(&mut files, b"2\t1\tfile.rs\n");
        merge_untracked(&mut files, b" file.rs\0file.rs \0");
        assert_eq!(files.len(), 3);
        assert_eq!(files["file.rs"].additions, 2);
        assert_eq!(files[" file.rs"].additions, 0);
    }

    #[tokio::test]
    async fn bounded_git_refuses_partial_output() {
        let data = bounded(".", &["--version"], &[], 512, 3).await.unwrap();
        assert!(data.starts_with(b"git version"));
        assert!(bounded(".", &["--version"], &[], data.len() - 1, 3).await.is_none());
        assert_eq!(bounded(".", &["--version"], &[], data.len(), 3).await.unwrap(), data);
    }
}
