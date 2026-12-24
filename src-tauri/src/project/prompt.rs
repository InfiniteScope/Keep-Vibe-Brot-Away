//! Publish a prompt as one complete file. Never append bytes to the visible
//! name: a process can die after any short write, even inside a UTF-8 scalar.
use super::{Dir, DirExt, File, FollowSymlinks, OpenOptions, OpenOptionsFollowExt, open, subdir};
use cap_fs_ext::{MetadataExt, OpenOptionsSyncExt};
use cap_std::fs::{Metadata, OpenOptionsExt};
use std::io::{self, Read, Seek, Write};
#[cfg(any(test, windows))]
use std::path::Path;
use std::time::{Duration, Instant};

mod attachments;

const TARGET: &str = "next-prompt.md";
const LOCK: &str = ".next-prompt.lock";
const DENIED: io::ErrorKind = io::ErrorKind::PermissionDenied;

fn identity(info: &Metadata) -> io::Result<(u64, u64)> {
    #[cfg(windows)]
    {
        use cap_std::fs::MetadataExt as _;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        reject_if!(info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0, DENIED.into());
    }
    reject_if!(info.ino() == 0, DENIED.into());
    Ok((info.dev(), info.ino()))
}

fn metadata(dir: &Dir, name: &str) -> io::Result<Option<Metadata>> {
    match dir.symlink_metadata(name) {
        Ok(info) => {
            reject_if!(!info.is_file(), DENIED.into());
            identity(&info)?;
            Ok(Some(info))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn options() -> OpenOptions {
    let mut opts = OpenOptions::new();
    opts.write(true).follow(FollowSymlinks::No).nonblock(true);
    #[cfg(unix)]
    opts.mode(0o600);
    opts
}

fn lock(file: std::fs::File) -> io::Result<File> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(File::from_std(file)),
            Err(std::fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                #[cfg(test)]
                crate::state::process_tests::checkpoint(Path::new(TARGET), "contended");
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(e.into()),
        }
    }
}

// Lock a stable name, not the inode about to be replaced. Different profiles
// can write to this checkout. No waiter may open TARGET before taking the lock.
fn anchor(dir: &Dir) -> io::Result<File> {
    let mut opts = options();
    opts.read(true).create(true);
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
        opts.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
    }
    let valid = |m: &Metadata| m.len() == 0 && m.nlink() == 1 && m.is_file();
    reject_if!(metadata(dir, LOCK)?.is_some_and(|m| !valid(&m)), DENIED.into());
    let file = lock(dir.open_with(LOCK, &opts)?.into_std())?;
    let info = file.metadata()?;
    reject_if!(!valid(&info) || identity(&info)? != identity(&dir.symlink_metadata(LOCK)?)?, DENIED.into());
    Ok(file)
}

// The checkout isn't a private application directory. A glob or even a UUID
// is insufficient evidence to delete somebody else's file. Derive the staging
// name from this directory, its stable lock and the actual staged file.
fn stage_name(scope: &str, info: &Metadata) -> io::Result<String> {
    let (dev, ino) = identity(info)?;
    let birth = info.created().ok().and_then(|t| t.into_std().duration_since(std::time::UNIX_EPOCH).ok()).map(|t| t.as_nanos());
    let token = crate::prelude::short_id(format!("{scope}/{dev}/{ino}/{birth:?}"), 32);
    Ok(format!(".next-prompt.{token}.tmp"))
}

fn aliases(dir: &Dir, name: &str, info: &Metadata) -> io::Result<bool> {
    let Some(other) = metadata(dir, name)? else { return Ok(false) };
    Ok(other.nlink() == 2 && identity(&other)? == identity(info)?)
}

fn discard(dir: &Dir, scope: &str, name: &str) -> io::Result<()> {
    let Some(info) = metadata(dir, name)? else { return Ok(()) };
    if stage_name(scope, &info)? != name {
        return Ok(());
    }
    // A kill between the first hard link and unlink leaves two names.
    // Retire only our temporary name, never copy it over the visible file.
    if info.nlink() == 1 || (info.nlink() == 2 && aliases(dir, TARGET, &info)?) {
        dir.remove_file(name)?;
    }
    Ok(())
}

// This lock's empty reservation exists only until we know the file's ID.
// It must never contain data, or have any alias except its own staging name.
fn reservation(scope: &str) -> String {
    format!(".next-prompt.{}.new", crate::prelude::short_id(scope, 32))
}

fn release_reservation(dir: &Dir, scope: &str, expected: Option<&File>) -> io::Result<()> {
    let empty = reservation(scope);
    let Some(info) = metadata(dir, &empty)? else { return Ok(()) };
    if let Some(file) = expected {
        reject_if!(identity(&info)? != identity(&file.metadata()?)?, DENIED.into());
    }
    reject_if!(info.len() != 0 || !(info.nlink() == 1 || info.nlink() == 2 && aliases(dir, &stage_name(scope, &info)?, &info)?), DENIED.into());
    dir.remove_file(empty)
}

fn recover(dir: &Dir, scope: &str) -> io::Result<()> {
    release_reservation(dir, scope, None)?;
    for entry in dir.entries()? {
        let entry = entry?;
        let name = entry.file_name();
        if let Some(name) = name.to_str()
            && let Some(token) = name.strip_prefix(".next-prompt.").and_then(|s| s.strip_suffix(".tmp"))
            && token.len() == 32
            && token.bytes().all(|b| b.is_ascii_hexdigit())
            && entry.file_type()?.is_file()
        {
            discard(dir, scope, name)?;
        }
    }
    Ok(())
}

fn stage(dir: &Dir, scope: &str) -> io::Result<(String, File)> {
    let empty = reservation(scope);
    let mut opts = options();
    opts.read(true).create_new(true);
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ};
        opts.share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE);
    }
    let file = dir.open_with(&empty, &opts)?;
    let name = stage_name(scope, &dir.symlink_metadata(&empty)?)?;
    // Unlike rename, linking never replaces a pre-existing file.
    let linked = dir.hard_link(&empty, dir, &name);
    release_reservation(dir, scope, Some(&file))?;
    linked?;
    let info = dir.symlink_metadata(&name)?;
    reject_if!(info.nlink() != 1 || identity(&info)? != identity(&file.metadata()?)?, DENIED.into());
    Ok((name, file))
}

fn matches_source(info: &Metadata, before: &Metadata) -> io::Result<bool> {
    Ok(info.is_file()
        && info.nlink() == 1
        && info.permissions() == before.permissions()
        && identity(info)? == identity(before)?
        && info.len() == before.len()
        && info.modified()? == before.modified()?)
}

fn copy_source(dir: &Dir, dest: &mut File) -> io::Result<Option<(File, Metadata)>> {
    let Some(before) = metadata(dir, TARGET)? else { return Ok(None) };
    reject_if!(before.nlink() != 1 || before.permissions().readonly(), DENIED.into());
    // Preserve the original write access check without truncating anything.
    let mut opts = options();
    opts.read(true);
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ};
        opts.share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE);
    }
    let source = dir.open_with(TARGET, &opts)?;
    reject_if!(!matches_source(&source.metadata()?, &before)?, DENIED.into());
    attachments::check(&source, dest)?;
    let copied = io::copy(&mut (&source).take(before.len()), dest)?;
    reject_if!(copied != before.len(), io::ErrorKind::UnexpectedEof.into());
    Ok(Some((source, before)))
}

fn write_block(file: &mut File, prompt: &str) -> io::Result<String> {
    let stamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
    let block = format!("\n## {stamp}\n{prompt}\n");
    let bytes = block.as_bytes();
    #[cfg(test)]
    let bytes = {
        let mid = (block.len() / 2..block.len()).find(|&i| !block.is_char_boundary(i)).unwrap_or(block.len() / 2);
        file.write_all(&bytes[..mid])?;
        crate::state::process_tests::checkpoint(Path::new(TARGET), "partial");
        &bytes[mid..]
    };
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(block)
}

// A timestamp alone misses equal-length edits on coarse filesystems. Check
// the old bytes as well as the new block without loading the history into RAM.
fn verify(mut staged: &File, source: Option<&(File, Metadata)>, block: &str) -> io::Result<()> {
    staged.rewind()?;
    let mut buf = [0; 32768];
    if let Some((file, before)) = source {
        let mut file = file;
        file.rewind()?;
        let mut left = before.len();
        let mut old = [0; 32768];
        while left != 0 {
            let n = left.min(old.len() as u64) as usize;
            file.read_exact(&mut old[..n])?;
            staged.read_exact(&mut buf[..n])?;
            reject_if!(buf[..n] != old[..n], DENIED.into());
            left -= n as u64;
        }
    }
    for chunk in block.as_bytes().chunks(buf.len()) {
        staged.read_exact(&mut buf[..chunk.len()])?;
        reject_if!(&buf[..chunk.len()] != chunk, DENIED.into());
    }
    reject_if!(staged.read(&mut [0])? != 0, DENIED.into());
    Ok(())
}

fn checkout(root: &str) -> io::Result<Dir> {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        // Windows cap-std operations require a local drive path.
        let local = |p: &Path| matches!(p.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)));
        reject_if!(!local(&std::path::absolute(root)?) || !local(&Path::new(root).canonicalize()?), DENIED.into());
    }
    open(root)
}

pub fn append_prompt(root: &str, prompt: &str) -> io::Result<()> {
    append_using(root, prompt, || {
        #[cfg(test)]
        crate::state::process_tests::checkpoint(Path::new(TARGET), "staged");
    })
}

fn append_using(root: &str, prompt: &str, staged: impl FnOnce()) -> io::Result<()> {
    let dir = subdir(&checkout(root)?, ".kvba")?;
    let location = identity(&dir.dir_metadata()?)?;
    // A Unix lock file can be unlinked. Lock an ordinary descriptor for the
    // directory as well (cap-std's own directory descriptor may be O_PATH).
    #[cfg(unix)]
    let directory = lock(dir.open(".")?.into_std())?;
    let anchor = anchor(&dir)?;
    let (dev, ino) = identity(&anchor.metadata()?)?;
    let scope = format!("{}/{}/{dev}/{ino}", location.0, location.1);
    recover(&dir, &scope)?;
    #[cfg(test)]
    crate::state::process_tests::checkpoint(Path::new(TARGET), "locked");

    let (name, mut file) = stage(&dir, &scope)?;
    let result = (|| {
        let source = copy_source(&dir, &mut file)?;
        let block = write_block(&mut file, prompt)?;
        staged();
        verify(&file, source.as_ref(), &block)?;
        let staged = dir.symlink_metadata(&name)?;
        reject_if!(!staged.is_file() || staged.nlink() != 1 || identity(&staged)? != identity(&file.metadata()?)?, DENIED.into());
        reject_if!(identity(&checkout(root)?.open_dir_nofollow(".kvba")?.dir_metadata()?)? != location, DENIED.into());
        reject_if!(identity(&dir.symlink_metadata(LOCK)?)? != (dev, ino), DENIED.into());
        if let Some((original, before)) = source {
            reject_if!(!matches_source(&dir.symlink_metadata(TARGET)?, &before)?, DENIED.into());
            #[cfg(unix)]
            {
                use cap_std::fs::{Permissions, PermissionsExt};
                file.set_permissions(Permissions::from_mode(before.permissions().mode() & 0o777))?;
                file.sync_all()?;
            }
            attachments::check(&original, &file)?;
            dir.rename(&name, &dir, TARGET)?;
        } else {
            dir.hard_link(&name, &dir, TARGET)?;
            #[cfg(test)]
            crate::state::process_tests::checkpoint(Path::new(TARGET), "linked");
            if let Err(e) = discard(&dir, &scope, &name) {
                log::warn!("修复提示已发布，暂存名待清理 {:?}", e.kind());
            }
        }
        #[cfg(unix)]
        if let Err(e) = directory.sync_all() {
            log::warn!("修复提示已发布，目录同步失败 {:?}", e.kind());
        }
        #[cfg(test)]
        crate::state::process_tests::checkpoint(Path::new(TARGET), "flushed");
        Ok(())
    })();
    result.inspect_err(|_| {
        let _ = discard(&dir, &scope, &name);
    })
}

#[cfg(test)]
mod tests;
