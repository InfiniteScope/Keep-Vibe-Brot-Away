//! Local Git evidence collection for a completed WorkUnit.
//!
//! Commands are executed directly without a shell, with prompts disabled and a
//! hard timeout. The result is a worktree-at-turn-end snapshot, not a claim that
//! every visible change was authored by the just-finished Agent turn.

use std::collections::BTreeMap;
use std::time::Duration;

use tokio::process::Command;
use tokio::time::timeout;

use super::{ChangeScope, ChangeSet, FileChange};

const GIT_TIMEOUT: Duration = Duration::from_secs(3);

pub async fn collect(project_path: &str) -> ChangeSet {
    collect_from(project_path, false).await
}

pub(crate) async fn collect_linked(project_path: &str) -> ChangeSet {
    if let Err(error) = crate::codex::validate_project(project_path) {
        return ChangeSet {
            collection_error: Some(error.to_owned()),
            ..Default::default()
        };
    }
    collect_from(project_path, true).await
}

async fn collect_from(project_path: &str, linked: bool) -> ChangeSet {
    let root = match run_git(project_path, &["rev-parse", "--show-toplevel"]).await {
        Ok(output) => String::from_utf8_lossy(&output).trim().to_string(),
        Err(error) => {
            return ChangeSet {
                scope: ChangeScope::Unavailable,
                collection_error: Some(error),
                ..Default::default()
            };
        }
    };
    if root.is_empty() || (linked && !crate::codex::same_root(&root, project_path)) {
        return ChangeSet {
            scope: ChangeScope::Unavailable,
            collection_error: Some("无法确认 Git 仓库根目录。".into()),
            ..Default::default()
        };
    }

    let head = run_git(&root, &["rev-parse", "--verify", "HEAD"])
        .await
        .ok()
        .map(|output| String::from_utf8_lossy(&output).trim().to_string())
        .filter(|value| !value.is_empty());
    let mut files = BTreeMap::<String, FileChange>::new();
    let mut errors = Vec::new();

    if let Some(base) = head.as_deref() {
        match run_git(
            &root,
            &[
                "diff",
                "--numstat",
                "--find-renames",
                "--no-ext-diff",
                "--no-textconv",
                base,
                "--",
            ],
        )
        .await
        {
            Ok(output) => merge_numstat(&mut files, &output),
            Err(error) => errors.push(error),
        }
    } else {
        for args in [
            &[
                "diff",
                "--numstat",
                "--no-ext-diff",
                "--no-textconv",
                "--cached",
                "--",
            ][..],
            &["diff", "--numstat", "--no-ext-diff", "--no-textconv", "--"][..],
        ] {
            match run_git(&root, args).await {
                Ok(output) => merge_numstat(&mut files, &output),
                Err(error) => errors.push(error),
            }
        }
    }

    let tracked = files.len();
    match run_git(&root, &["ls-files", "--others", "--exclude-standard", "-z"]).await {
        Ok(output) => merge_untracked(&mut files, &output),
        Err(error) => errors.push(error),
    }

    let scope = if errors.is_empty() {
        ChangeScope::WorktreeAtTurnEnd
    } else if files.is_empty() {
        ChangeScope::Unavailable
    } else {
        ChangeScope::PartialWorktreeAtTurnEnd
    };
    // A failed comparison is not evidence that the change was cosmetic.
    let formatting_only = if let Some(base) = head.as_deref().filter(|_| {
        errors.is_empty()
            && tracked != 0
            && tracked == files.len()
            && files.values().all(|f| f.additions != 0 || f.deletions != 0)
    }) {
        if files.keys().all(|path| path.ends_with(".rs")) {
            super::layout::check(&root, base).await
        } else {
            run_git(
                &root,
                &[
                    "diff",
                    "--numstat",
                    "--ignore-blank-lines",
                    "--ignore-space-at-eol",
                    "--no-ext-diff",
                    "--no-textconv",
                    base,
                    "--",
                ],
            )
            .await
            .is_ok_and(|diff| diff.is_empty())
        }
    } else {
        false
    };
    ChangeSet {
        formatting_only,
        review: None,
        base_ref: head,
        // None means that the other side is the worktree, not an unknown commit.
        head_ref: None,
        files: files.into_values().collect(),
        scope,
        collection_error: (!errors.is_empty()).then(|| errors.join("; ")),
    }
}

// Desktop launchers can have a different PATH from the terminal. Git for
// Windows registers its install root independently of the shell environment.
#[cfg(windows)]
fn installed_git() -> Option<std::path::PathBuf> {
    use std::path::PathBuf;
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    use winreg::RegKey;

    let registered = [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE]
        .into_iter()
        .filter_map(|hive| {
            RegKey::predef(hive)
                .open_subkey(r"SOFTWARE\GitForWindows")
                .ok()?
                .get_value::<String, _>("InstallPath")
                .ok()
                .map(PathBuf::from)
        });
    let defaults = [
        std::env::var_os("ProgramFiles").map(|dir| PathBuf::from(dir).join("Git")),
        std::env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("Programs/Git")),
    ];
    registered
        .chain(defaults.into_iter().flatten())
        .filter(|root| root.is_absolute())
        .map(|root| root.join("cmd/git.exe"))
        .find(|exe| exe.is_file())
}

pub(super) fn git_command(project_path: &str, args: &[&str]) -> Command {
    #[cfg(windows)]
    let mut command = Command::new(installed_git().unwrap_or_else(|| "git".into()));
    #[cfg(not(windows))]
    let mut command = Command::new("git");
    // A completed turn may run several Git queries from the tray process.
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    command
        .arg("--no-optional-locks")
        .arg("-c")
        .arg("core.quotepath=false")
        .arg("-c")
        .arg("core.fsmonitor=false")
        .arg("-C")
        .arg(project_path)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        // The desktop process can be launched from a shell associated with
        // some other checkout. Never let that override the selected repository.
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .env_remove("GIT_INDEX_FILE")
        .kill_on_drop(true);
    command
}

async fn run_git(project_path: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    let mut command = git_command(project_path, args);
    let output = timeout(GIT_TIMEOUT, command.output())
        .await
        .map_err(|_| {
            format!(
                "Git 命令超时({}s):{}",
                GIT_TIMEOUT.as_secs(),
                args.join(" ")
            )
        })?
        .map_err(|error| format!("无法执行 Git:{error}"))?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail: String = stderr.trim().chars().take(240).collect();
        Err(format!(
            "Git 命令失败({}):{}",
            output.status.code().unwrap_or(-1),
            detail
        ))
    }
}

pub(crate) fn merge_numstat(files: &mut BTreeMap<String, FileChange>, output: &[u8]) {
    let text = String::from_utf8_lossy(output);
    for line in text.lines() {
        let mut parts = line.trim_end_matches('\r').splitn(3, '\t');
        let Some(additions) = parts.next() else {
            continue;
        };
        let Some(deletions) = parts.next() else {
            continue;
        };
        let Some(path) = parts.next() else {
            continue;
        };
        if path.trim().is_empty() {
            continue;
        }
        let entry = files.entry(path.to_string()).or_insert_with(|| FileChange {
            path: path.to_string(),
            ..Default::default()
        });
        entry.additions = entry.additions.saturating_add(parse_count(additions));
        entry.deletions = entry.deletions.saturating_add(parse_count(deletions));
    }
}

fn merge_untracked(files: &mut BTreeMap<String, FileChange>, output: &[u8]) {
    let text = String::from_utf8_lossy(output);
    for path in text
        .split('\0')
        .map(str::trim)
        .filter(|path| !path.is_empty())
    {
        files.entry(path.to_string()).or_insert_with(|| FileChange {
            path: path.to_string(),
            ..Default::default()
        });
    }
}

fn parse_count(value: &str) -> u64 {
    value.parse().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_numstat_and_keeps_unicode_paths() {
        let mut files = BTreeMap::new();
        merge_numstat(
            &mut files,
            "12\t3\tsrc/入口.rs\n-\t-\tassets/logo.bin\n".as_bytes(),
        );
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
}
