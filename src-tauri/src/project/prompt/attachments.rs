//! Replacing the inode also replaces data outside the ordinary byte stream.
//! Leave the original in place if we cannot account for that data. Inspect
//! the same open handles used by the copy, never a second path or an ADS name.
use super::{File, io};

fn conflict() -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, "修复提示文件含有无法原样保留的附加数据，已保留原稿")
}

#[cfg(windows)]
pub(super) fn check(source: &File, _stage: &File) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{FILE_STREAM_INFO, FileStreamInfo, GetFileInformationByHandleEx};

    #[repr(align(8))]
    struct Buffer([u8; 4096]);
    let mut buffer = Buffer([0; 4096]);
    let bytes = &mut buffer.0;
    // SAFETY: the handle stays open and the aligned writable buffer covers
    // the advertised size. Never follow variable-length offsets in the reply.
    let ok = unsafe { GetFileInformationByHandleEx(source.as_raw_handle(), FileStreamInfo, bytes.as_mut_ptr().cast(), bytes.len() as u32) };
    reject_if!(ok == 0, io::Error::last_os_error());
    const NAME: usize = std::mem::offset_of!(FILE_STREAM_INFO, StreamName);
    const DEFAULT: &[u8] = b":\0:\0$\0D\0A\0T\0A\0";
    // NextEntryOffset must be zero, with only the unnamed ::$DATA stream.
    reject_if!(
        bytes[..4] != [0; 4] || bytes[4..8] != (DEFAULT.len() as u32).to_le_bytes() || &bytes[NAME..NAME + DEFAULT.len()] != DEFAULT,
        conflict()
    );
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn check(source: &File, stage: &File) -> io::Result<()> {
    use rustix::fs::{fgetxattr, flistxattr};

    // A directory may supply the same attributes to every file it creates.
    // Keep those if equal. Never propagate arbitrary ACLs or other attributes
    // from an untrusted checkout to the new file. Oversized lists fail closed.
    let mut names = vec![0u8; 65536];
    let len = flistxattr(source, &mut names[..])?;
    if len > 0 {
        let mut inherited = vec![0u8; 65536];
        let mut prior = vec![0u8; 65536];
        for name in names[..len].split(|b| *b == 0).filter(|s| !s.is_empty()) {
            let new_len = fgetxattr(stage, name, &mut inherited[..]).map_err(|_| conflict())?;
            let old_len = fgetxattr(source, name, &mut prior[..])?;
            reject_if!(prior[..old_len] != inherited[..new_len], conflict());
        }
    }
    Ok(())
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub(super) fn check(_source: &File, _stage: &File) -> io::Result<()> {
    Err(conflict())
}
