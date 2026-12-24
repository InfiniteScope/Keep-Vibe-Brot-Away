//! Shared I/O for project evidence, practice, facts and suggested fixes.
use cap_fs_ext::{DirExt, FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::fs::{Dir, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;

queries! { pub open(root: impl AsRef<Path>) -> io::Result<Dir> = Dir::open_ambient_dir(root, cap_std::ambient_authority()); }

pub fn file(root: &Dir, path: &str) -> io::Result<File> {
    use io::ErrorKind::InvalidInput;
    reject_if!(
        path.contains(['\\', ':']) || path.split('/').any(|s| matches!(s, "" | "." | "..") || s.eq_ignore_ascii_case(".git")),
        InvalidInput.into()
    );
    let (mut dir, mut parts) = (root.try_clone()?, path.split('/'));
    let file = parts.next_back().ok_or(InvalidInput)?;
    for name in parts {
        dir = dir.open_dir_nofollow(name)?;
        reject_if!(dir.symlink_metadata(".git").is_ok(), InvalidInput.into());
    }
    reject_if!(!dir.symlink_metadata(file)?.is_file(), InvalidInput.into());
    let handle = dir.open_with(file, OpenOptions::new().read(true).follow(FollowSymlinks::No))?;
    reject_if!(!handle.metadata()?.is_file(), InvalidInput.into());
    Ok(handle)
}

pub fn read(root: &Dir, path: &str, limit: usize) -> io::Result<String> {
    let mut value = String::new();
    file(root, path)?.take((limit + 1) as u64).read_to_string(&mut value)?;
    reject_if!(value.len() > limit || value.contains('\0'), io::ErrorKind::InvalidData.into());
    Ok(value)
}

// Only create one validated component at a time. Never follow an existing link.
pub fn subdir(dir: &Dir, name: &str) -> io::Result<Dir> {
    if let Err(e) = dir.create_dir(name) {
        reject_if!(e.kind() != io::ErrorKind::AlreadyExists, e);
    }
    dir.open_dir_nofollow(name)
}

pub fn append_prompt(root: &str, prompt: &str) -> io::Result<()> {
    use std::time::{Duration, Instant};

    let (dir, mut opts) = (subdir(&open(root)?, ".kvba")?, OpenOptions::new());
    // Windows cannot lock an append-only handle. Read access is for the lock
    // only: never inspect, truncate or rewrite existing prompt contents.
    opts.create(true).read(true).append(true).follow(FollowSymlinks::No);
    let file = dir.open_with("next-prompt.md", &opts)?;
    let info = file.metadata()?;
    reject_if!(!info.is_file() || info.nlink() != 1, io::ErrorKind::PermissionDenied.into());
    // Different desktop data directories can refer to the same checkout.
    // Hold the destination lock across short writes and the final flush.
    let file = file.into_std();
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match file.try_lock() {
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => return Err(e.into()),
        }
    }
    let mut file = File::from_std(file);
    reject_if!(file.metadata()?.nlink() != 1, io::ErrorKind::PermissionDenied.into());
    #[cfg(test)]
    crate::state::process_tests::checkpoint(Path::new("next-prompt.md"), "locked");
    let stamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
    file.write_all(format!("\n## {stamp}\n{prompt}\n").as_bytes())?;
    file.sync_all()?;
    #[cfg(test)]
    crate::state::process_tests::checkpoint(Path::new("next-prompt.md"), "flushed");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn invalid_or_nested_evidence_cannot_be_treated_as_deleted() {
        let root = tempfile::tempdir().unwrap();
        let dir = open(root.path()).unwrap();
        dir.create_dir_all("nested/.git").unwrap();
        dir.write("nested/app.ts", b"foreign").unwrap();
        dir.write("huge", b"12345").unwrap();
        dir.write("binary", [0, 1]).unwrap();
        for file in ["nested/app.ts", "nested/../huge", "../huge", ".git/test", "huge", "binary"] {
            assert_ne!(read(&dir, file, 4).unwrap_err().kind(), io::ErrorKind::NotFound, "{file}");
        }
        assert_eq!(read(&dir, "missing", 1).unwrap_err().kind(), io::ErrorKind::NotFound);
        assert_eq!(read(&dir, "huge", 5).unwrap(), "12345");
    }

    #[test]
    fn suggested_fixes_append_without_truncating_prior_prompts() {
        let dir = tempfile::tempdir().unwrap();
        for prompt in ["第一条", "第二条"] {
            append_prompt(dir.path().to_str().unwrap(), prompt).unwrap();
        }
        let saved = fs::read_to_string(dir.path().join(".kvba/next-prompt.md")).unwrap();
        assert!(saved.find("第一条").unwrap() < saved.find("第二条").unwrap());
    }

    #[test]
    fn concurrent_prompt_writers_keep_each_block_intact() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().to_str().unwrap();
        let prompts = (0..8).map(|i| format!("entry-{i} {}", format!("修复 {i}。").repeat(16384))).collect::<Vec<_>>();
        let start = std::sync::Barrier::new(prompts.len());
        std::thread::scope(|scope| {
            for prompt in &prompts {
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    append_prompt(path, prompt).unwrap();
                });
            }
        });
        let saved = fs::read_to_string(root.path().join(".kvba/next-prompt.md")).unwrap();
        assert_eq!(saved.lines().filter(|s| s.starts_with("## ")).count(), prompts.len());
        for prompt in prompts {
            assert_eq!(saved.lines().filter(|&line| line == prompt).count(), 1);
        }
    }

    #[test]
    fn prompt_append_refuses_an_alias_to_an_existing_file() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("unrelated.md");
        fs::write(&source, b"original").unwrap();
        fs::create_dir(root.path().join(".kvba")).unwrap();
        fs::hard_link(&source, root.path().join(".kvba/next-prompt.md")).unwrap();
        assert!(append_prompt(root.path().to_str().unwrap(), "do not append").is_err());
        assert_eq!(fs::read(source).unwrap(), b"original");
    }

    #[test]
    fn output_and_input_reject_links() {
        let root = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let linked = root.path().join(".kvba");
        #[cfg(windows)]
        if std::os::windows::fs::symlink_dir(elsewhere.path(), &linked).is_err() {
            // An unprivileged Windows process can create a directory junction.
            assert!(
                std::process::Command::new("cmd")
                    .args(["/D", "/C", "mklink", "/J"])
                    .arg(&linked)
                    .arg(elsewhere.path())
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(elsewhere.path(), &linked).unwrap();
        fs::write(elsewhere.path().join("next-prompt.md"), b"private").unwrap();
        assert!(file(&open(root.path()).unwrap(), ".kvba/next-prompt.md").is_err());
        assert!(append_prompt(root.path().to_str().unwrap(), "no").is_err());
        assert_eq!(fs::read(elsewhere.path().join("next-prompt.md")).unwrap(), b"private");
    }
}
