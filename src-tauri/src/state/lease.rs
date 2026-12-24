//! One local writer per physical data directory. The OS owns the lock. The
//! empty file stays in place, including after a kill. Deleting a "stale" file
//! would let two processes take locks on different directory entries.
use crate::prelude::*;
use cap_fs_ext::{FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::fs::{OpenOptions, OpenOptionsExt};

pub(crate) const LOCK_NAME: &str = ".kvba-writer.lock";
pub(crate) const UNAVAILABLE: &str = "无法确认当前 KVBA 数据目录，请检查目录后重启。";
#[derive(Debug, thiserror::Error)]
#[error("另一个 KVBA 进程正在使用此数据目录，请先退出该实例再重试。")]
pub(crate) struct Busy;

pub(crate) fn check_directory(path: &Path) -> io::Result<()> {
    let info = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        reject_if!(info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0, io::ErrorKind::InvalidData.into());
    }
    reject_if!(!info.is_dir(), io::ErrorKind::InvalidData.into());
    Ok(())
}

#[derive(Debug)]
pub(crate) struct Writer {
    _file: fs::File,
    _directory: fs::File,
    root: PathBuf,
    identity: (u64, u64),
}

#[cfg(unix)]
impl Drop for Writer {
    fn drop(&mut self) {
        // flock belongs to the open file description. A concurrent fork can
        // keep both descriptions alive until exec, even with CLOEXEC. Do not
        // let that delay handing the lease to the next standalone operation.
        // Release the directory last so replacing the anchor cannot bypass it.
        let _ = self._file.unlock();
        let _ = self._directory.unlock();
    }
}

impl Writer {
    /// A lease follows the directory handle through a rename. A stored
    /// pathname does not. Refuse operations on a replacement directory,
    /// even if another instance has populated it with identical files.
    pub(crate) fn verify_root(&self) -> io::Result<()> {
        check_directory(&self.root)?;
        let info = project::open(&self.root)?.dir_metadata()?;
        if self.identity != (info.dev(), info.ino()) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "KVBA 数据目录已被替换，请重新启动。"));
        }
        Ok(())
    }
}

pub(crate) fn exclusive(dir: &Path) -> io::Result<Writer> {
    check_directory(dir)?;
    // On Unix an open file can be unlinked. Lock the directory inode as
    // well, so removal of the anchor cannot grant a second writer.
    #[cfg(unix)]
    let directory = {
        let handle = fs::File::open(dir)?;
        handle.try_lock()?;
        Dir::from_std_file(handle)
    };
    #[cfg(windows)]
    let directory = project::open(dir)?;
    let info = directory.dir_metadata()?;
    let identity = (info.dev(), info.ino());
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).follow(FollowSymlinks::No);
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
        // Keep other openers able to try the lock, deny delete/rename.
        options.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
    }
    #[cfg(unix)]
    options.mode(0o600);
    let file = directory.open_with(LOCK_NAME, &options)?;
    let info = file.metadata()?;
    reject_if!(!info.is_file() || info.len() != 0 || info.nlink() != 1, io::ErrorKind::InvalidData.into());
    let handle = file.into_std();
    handle.try_lock()?;
    let writer = Writer { _file: handle, _directory: directory.into_std_file(), root: std::path::absolute(dir)?, identity };
    writer.verify_root()?;
    Ok(writer)
}

/// Acquire before any cleanup, migration, receipt replay or endpoint publication.
pub(super) fn acquire(dir: &Path) -> anyhow::Result<(PathBuf, Arc<Writer>)> {
    fs::create_dir_all(dir)?;
    let root = dir.canonicalize()?;
    let writer = exclusive(&root).map_err(|error| match error.kind() {
        io::ErrorKind::WouldBlock => anyhow::Error::new(error).context(Busy),
        _ => anyhow::Error::new(error).context("无法锁定 KVBA 数据目录，已停止启动。请检查目录权限和锁文件。"),
    })?;
    if let Err(error) = store::cleanup_interrupted_writes(&root) {
        log::warn!("启动时未能清理未提交的临时文件，{:?}", error.kind());
    }
    Ok((root, Arc::new(writer)))
}

/// Create only the two expected components, rejecting links even when added
/// after startup. Every project key is generated from the normalized path.
pub(crate) fn project_directory(dir: &Path, key: &str) -> io::Result<PathBuf> {
    reject_if!(key.len() != 16 || !key.bytes().all(|b| b.is_ascii_hexdigit()), io::ErrorKind::InvalidInput.into());
    let projects = project::subdir(&project::open(dir)?, "projects")?;
    project::subdir(&projects, key)?;
    Ok(dir.join("projects").join(key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_directory_replacement_does_not_inherit_the_first_writers_authority() {
        let parent = tempfile::tempdir().unwrap();
        let dir = parent.path().join("data");
        let moved = parent.path().join("archived");
        let (_, first) = acquire(&dir).unwrap();
        let result = fs::rename(&dir, &moved);
        // Some Windows filesystems prohibit renaming a directory while
        // the writer anchor is open. This also keeps the two profiles apart.
        #[cfg(windows)]
        if let Err(error) = &result {
            assert!(matches!(error.raw_os_error(), Some(5 | 32)), "{error}");
            first.verify_root().unwrap();
            assert!(acquire(&dir).unwrap_err().is::<Busy>());
            return;
        }
        result.unwrap();
        let (_, next) = acquire(&dir).unwrap();
        next.verify_root().unwrap();
        assert_eq!(first.verify_root().unwrap_err().kind(), io::ErrorKind::InvalidData);
        assert!(acquire(&moved).unwrap_err().is::<Busy>());
        drop(first);
        acquire(&moved).unwrap();
    }

    #[test]
    fn exclusions_precede_cleanup_and_follow_the_directory() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("资料 one");
        let (real, guard) = acquire(&data).unwrap();
        let alias = data.join("..").join("资料 one");
        let staged = data.join(format!(".kvba.{}.tmp", uuid::Uuid::new_v4().simple()));
        fs::write(&staged, b"not committed").unwrap();
        let second = guard.clone();
        drop(guard);
        let err = acquire(&alias).unwrap_err();
        assert!(err.is::<Busy>());
        assert_eq!(err.downcast_ref::<io::Error>().unwrap().kind(), io::ErrorKind::WouldBlock);
        assert_eq!(fs::read(&staged).unwrap(), b"not committed");
        let _independent = acquire(&root.path().join("资料 two")).unwrap();
        #[cfg(windows)]
        {
            assert!(fs::rename(real.join(LOCK_NAME), real.join("renamed")).is_err());
            assert!(fs::remove_file(real.join(LOCK_NAME)).is_err());
        }
        drop(second);
        let next = acquire(&alias).unwrap();
        assert_eq!(next.0, real);
        assert_eq!(next.1._file.metadata().unwrap().len(), 0);
        drop(next);
        assert!(fs::read(data.join(LOCK_NAME)).unwrap().is_empty());
        assert!(!staged.exists());
    }

    #[test]
    #[cfg(unix)]
    fn duplicated_descriptors_do_not_extend_the_last_writers_lease() {
        let data = tempfile::tempdir().unwrap();
        let (_, first) = acquire(data.path()).unwrap();
        // dup shares the open file description just as fork does. Keep the
        // descriptors open throughout, so the test needs no scheduler timing.
        let file = first._file.try_clone().unwrap();
        let directory = first._directory.try_clone().unwrap();
        let last = first.clone();
        drop(first);
        assert!(acquire(data.path()).unwrap_err().is::<Busy>());
        drop(last);
        let (_, next) = acquire(data.path()).unwrap();
        drop((file, directory));
        assert!(acquire(data.path()).unwrap_err().is::<Busy>());
        drop(next);
        acquire(data.path()).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn unlinking_the_anchor_cannot_bypass_the_directory_lock() {
        let data = tempfile::tempdir().unwrap();
        let guard = exclusive(data.path()).unwrap();
        fs::remove_file(data.path().join(LOCK_NAME)).unwrap();
        assert_eq!(exclusive(data.path()).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        drop(guard);
        let _next = exclusive(data.path()).unwrap();
        assert!(data.path().join(LOCK_NAME).is_file());
    }

    #[test]
    fn never_truncate_or_lock_an_unrelated_file() {
        for mode in 0..3 {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join(LOCK_NAME);
            let other = root.path().join("existing");
            fs::write(&other, []).unwrap();
            match mode {
                0 => fs::write(&path, b"user data").unwrap(),
                1 => fs::create_dir(&path).unwrap(),
                _ => fs::hard_link(&other, &path).unwrap(),
            }
            assert!(acquire(root.path()).is_err());
            assert!(fs::read(&other).unwrap().is_empty());
            if mode == 0 {
                assert_eq!(fs::read(&path).unwrap(), b"user data");
            }
        }
    }

    #[test]
    fn redirected_project_data_is_rejected_at_startup_and_during_use() {
        let key = project_key("samples");
        for top in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let other = tempfile::tempdir().unwrap();
            let projects = root.path().join("projects");
            let link = if top {
                projects
            } else {
                fs::create_dir(&projects).unwrap();
                projects.join(&key)
            };
            #[cfg(unix)]
            std::os::unix::fs::symlink(other.path(), &link).unwrap();
            #[cfg(windows)]
            if std::os::windows::fs::symlink_dir(other.path(), &link).is_err() {
                let output = quiet("cmd").into_std().args(["/D", "/C", "mklink", "/J"]).arg(&link).arg(other.path()).output().unwrap();
                assert!(output.status.success(), "{output:?}");
            }
            assert!(crate::state::load_persisted(root.path()).is_err());
            assert!(project_directory(root.path(), &key).is_err());
            let candidate = store::CognitionSnapshot::new(&key, vec![], vec![]);
            let dir = root.path().join("projects").join(&key);
            assert!(store::save(&dir, &key, &candidate).is_err());
            assert!(store::save_if_current(&dir, &key, &candidate, None).is_err());
            assert!(fs::read_dir(other.path()).unwrap().next().is_none());
            if top {
                fs::create_dir(other.path().join(&key)).unwrap();
                assert!(store::save(&dir, &key, &candidate).is_err());
                assert!(fs::read_dir(other.path().join(&key)).unwrap().next().is_none());
            }
        }
    }
}
