//! Recovery after an interrupted same-directory atomic write.
use crate::prelude::*;
use cap_fs_ext::DirExt;
use uuid::Uuid;

pub(super) fn temporary_name(id: Uuid) -> String {
    format!(".kvba.{}.tmp", id.simple())
}

fn is_temporary(name: &str) -> bool {
    let Some(id) = name.strip_prefix(".kvba.").and_then(|s| s.strip_suffix(".tmp")) else { return false };
    Uuid::try_parse(id)
        .is_ok_and(|u| u.get_version() == Some(uuid::Version::Random) && u.get_variant() == uuid::Variant::RFC4122 && temporary_name(u) == name)
}

fn regular_file(entry: &cap_std::fs::DirEntry) -> io::Result<bool> {
    // DirEntry::metadata does not follow a symbolic link. Also skip Windows
    // reparse points that look like regular files to std::fs::FileType.
    let metadata = entry.metadata()?;
    #[cfg(windows)]
    {
        use cap_std::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        return_if!(metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0, Ok(false));
    }
    Ok(metadata.is_file())
}

/// Call only under the exclusive lease for this directory, before starting
/// workers. A staged name might hold an incomplete or unapproved change. It
/// never supplies the recovery value, even if the committed file is absent.
pub(crate) fn cleanup_interrupted_writes(dir: &Path) -> io::Result<usize> {
    crate::state::lease::check_directory(dir)?;
    let path = std::path::absolute(dir)?;
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else { return Err(io::ErrorKind::InvalidInput.into()) };
    let directory = project::open(parent)?.open_dir_nofollow(name)?;
    let mut removed = 0;
    for entry in directory.entries()? {
        let entry = entry?;
        if entry.file_name().to_str().is_some_and(is_temporary) && regular_file(&entry)? {
            entry.remove_file()?;
            removed += 1;
        }
    }
    Ok(removed)
}
