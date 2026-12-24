use super::*;
use std::fs;

fn fixture() -> (tempfile::TempDir, Dir) {
    let root = tempfile::tempdir().unwrap();
    let dir = subdir(&open(root.path()).unwrap(), ".kvba").unwrap();
    (root, dir)
}

#[test]
fn previous_bytes_need_not_be_text_or_end_with_a_newline() {
    let (root, dir) = fixture();
    let prior = b"\xef\xbb\xbf\xff\x00\r\nprevious".repeat(8193);
    dir.write(TARGET, &prior).unwrap();
    append_prompt(root.path().to_str().unwrap(), "完整\n第二行").unwrap();
    let bytes = dir.read(TARGET).unwrap();
    let block = std::str::from_utf8(bytes.strip_prefix(prior.as_slice()).unwrap()).unwrap();
    assert!(block.starts_with("\n## ") && block.ends_with("\n完整\n第二行\n"));
    assert_eq!(dir.entries().unwrap().count(), 2);
}

#[test]
fn an_empty_existing_file_can_receive_its_first_prompt() {
    let (root, dir) = fixture();
    dir.write(TARGET, []).unwrap();
    append_prompt(root.path().to_str().unwrap(), "first").unwrap();
    assert!(dir.read(TARGET).unwrap().ends_with(b"\nfirst\n"));
}

#[cfg(windows)]
#[test]
fn a_named_data_stream_survives_an_attempted_append() {
    let (root, dir) = fixture();
    dir.write(TARGET, b"original").unwrap();
    let notes = root.path().join(".kvba").join("next-prompt.md:kvba-test-notes");
    fs::write(&notes, b"notes").unwrap();
    let error = append_prompt(root.path().to_str().unwrap(), "no").unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Unsupported);
    assert_eq!(fs::read(notes).unwrap(), b"notes");
    assert_eq!(dir.read(TARGET).unwrap(), b"original");
    assert_eq!(dir.entries().unwrap().count(), 2);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn attached_attributes_survive_even_if_added_after_copying() {
    use rustix::fs::{XattrFlags, fgetxattr, fsetxattr};

    let (root, dir) = fixture();
    dir.write(TARGET, b"original").unwrap();
    let key = "user.kvba-test-notes";
    let path = root.path().to_str().unwrap();
    let result = append_using(path, "no", || {
        let file = dir.open_with(TARGET, OpenOptions::new().write(true)).unwrap();
        fsetxattr(&file, key, b"notes", XattrFlags::CREATE).unwrap();
    });
    assert!(result.is_err());
    assert!(append_prompt(path, "no").is_err());
    let mut value = [0; 32];
    let len = fgetxattr(dir.open(TARGET).unwrap(), key, &mut value[..]).unwrap();
    assert_eq!(&value[..len], b"notes");
    assert_eq!(dir.read(TARGET).unwrap(), b"original");
    assert_eq!(dir.entries().unwrap().count(), 2);
}

#[test]
fn refuse_a_readonly_file_even_if_the_parent_is_writable() {
    let (root, dir) = fixture();
    dir.write(TARGET, b"private").unwrap();
    let saved = dir.metadata(TARGET).unwrap().permissions();
    let mut locked = saved.clone();
    locked.set_readonly(true);
    dir.set_permissions(TARGET, locked).unwrap();
    let result = append_prompt(root.path().to_str().unwrap(), "no");
    dir.set_permissions(TARGET, saved).unwrap();
    assert!(result.is_err());
    assert_eq!(dir.read(TARGET).unwrap(), b"private");
    assert_eq!(dir.entries().unwrap().count(), 2);
}

#[test]
fn refuse_nonempty_or_aliased_lock_files() {
    let (root, dir) = fixture();
    let path = root.path().to_str().unwrap();
    dir.write(LOCK, b"unrelated").unwrap();
    assert!(append_prompt(path, "no").is_err());
    assert_eq!(dir.read(LOCK).unwrap(), b"unrelated");
    dir.write(LOCK, []).unwrap();
    dir.hard_link(LOCK, &dir, "alias").unwrap();
    assert!(append_prompt(path, "no").is_err());
    assert_eq!(dir.metadata(LOCK).unwrap().nlink(), 2);
    assert!(!dir.exists(TARGET));
}

#[test]
fn reservation_recovery_only_retires_its_own_empty_pair() {
    let (_root, dir) = fixture();
    let scope = "test";
    let empty = reservation(scope);
    dir.write(&empty, []).unwrap();
    recover(&dir, scope).unwrap();
    assert!(!dir.exists(&empty));

    dir.write(&empty, []).unwrap();
    let name = stage_name(scope, &dir.symlink_metadata(&empty).unwrap()).unwrap();
    dir.hard_link(&empty, &dir, &name).unwrap();
    recover(&dir, scope).unwrap();
    assert_eq!(dir.entries().unwrap().count(), 0);

    dir.write(&empty, b"not a reservation").unwrap();
    assert!(recover(&dir, scope).is_err());
    assert_eq!(dir.read(&empty).unwrap(), b"not a reservation");
}

#[test]
fn recovery_does_not_publish_or_delete_unrelated_files() {
    let (_root, dir) = fixture();
    let scope = "test";
    let (old_name, mut file) = stage(&dir, scope).unwrap();
    file.write_all(b"partial").unwrap();
    drop(file);
    dir.rename(&old_name, &dir, "moved").unwrap();
    dir.write(&old_name, b"replacement").unwrap();
    let (aliased, file) = stage(&dir, scope).unwrap();
    drop(file);
    dir.hard_link(&aliased, &dir, "unrelated").unwrap();
    let (orphan, file) = stage(&dir, scope).unwrap();
    drop(file);
    recover(&dir, scope).unwrap();
    assert!(!dir.exists(&orphan));
    assert!(!dir.exists(TARGET));
    assert_eq!(dir.read(&old_name).unwrap(), b"replacement");
    assert_eq!(dir.read("moved").unwrap(), b"partial");
    assert_eq!(dir.metadata(&aliased).unwrap().nlink(), 2);
    assert!(dir.exists("unrelated"));
}

#[test]
fn a_new_or_replaced_target_wins_over_the_staged_append() {
    for existing in [false, true] {
        let (root, dir) = fixture();
        if existing {
            dir.write(TARGET, b"original").unwrap();
        }
        let result = append_using(root.path().to_str().unwrap(), "no", || {
            if existing {
                dir.rename(TARGET, &dir, "saved").unwrap();
            }
            dir.write(TARGET, b"external").unwrap();
        });
        assert!(result.is_err());
        assert_eq!(dir.read(TARGET).unwrap(), b"external");
        if existing {
            assert_eq!(dir.read("saved").unwrap(), b"original");
        }
        assert_eq!(dir.entries().unwrap().count(), 2 + usize::from(existing));
    }
}

#[cfg(windows)]
#[test]
fn a_reader_denying_delete_cannot_force_an_in_place_fallback() {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
    let (root, dir) = fixture();
    dir.write(TARGET, b"original").unwrap();
    let path = root.path().to_str().unwrap();
    let reader =
        fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE).open(root.path().join(".kvba").join(TARGET)).unwrap();
    assert!(append_prompt(path, "no").is_err());
    assert_eq!(dir.read(TARGET).unwrap(), b"original");
    assert_eq!(dir.entries().unwrap().count(), 2);
    drop(reader);
    append_prompt(path, "ok").unwrap();
}

#[cfg(unix)]
#[test]
fn same_size_edits_and_restricted_permissions_survive() {
    use cap_std::fs::{Permissions, PermissionsExt};
    let (root, dir) = fixture();
    let path = root.path().to_str().unwrap();
    let target = root.path().join(".kvba").join(TARGET);
    dir.write(TARGET, b"original").unwrap();
    let modified = fs::metadata(&target).unwrap().modified().unwrap();
    let result = append_using(path, "no", || {
        dir.write(TARGET, b"external").unwrap();
        fs::File::options().write(true).open(&target).unwrap().set_modified(modified).unwrap();
    });
    assert!(result.is_err());
    assert_eq!(dir.read(TARGET).unwrap(), b"external");
    dir.set_permissions(TARGET, Permissions::from_mode(0o644)).unwrap();
    let result = append_using(path, "no", || dir.set_permissions(TARGET, Permissions::from_mode(0o600)).unwrap());
    assert!(result.is_err());
    assert_eq!(dir.read(TARGET).unwrap(), b"external");
    append_prompt(path, "ok").unwrap();
    assert_eq!(dir.metadata(TARGET).unwrap().permissions().mode() & 0o777, 0o600);
}

#[cfg(unix)]
#[test]
fn never_follow_a_link_to_the_target_or_anchor() {
    for name in [TARGET, LOCK] {
        let (root, dir) = fixture();
        let elsewhere = root.path().join("unrelated");
        fs::write(&elsewhere, []).unwrap();
        std::os::unix::fs::symlink(&elsewhere, root.path().join(".kvba").join(name)).unwrap();
        assert!(append_prompt(root.path().to_str().unwrap(), "no").is_err());
        assert!(dir.symlink_metadata(name).unwrap().is_symlink());
        assert!(fs::read(&elsewhere).unwrap().is_empty());
    }
}
