use super::*;
use std::process::Command;

fn git(path: &str, args: &[&str]) -> String {
    let r = Command::new("git")
        .args([
            "-C",
            path,
            "-c",
            "user.name=Example",
            "-c",
            "user.email=dev@example.invalid",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "core.hooksPath=.git/no-hooks",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(r.status.success(), "{:?} {}", args, String::from_utf8_lossy(&r.stderr));
    String::from_utf8(r.stdout).unwrap().trim().into()
}

#[tokio::test]
async fn committed_paths_and_subjects_only_at_the_requested_tip() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().canonicalize().unwrap();
    let path = root.to_str().unwrap().trim_start_matches(r"\\?\");
    git(path, &["init", "-q", "--template=", "-b", "main"]);
    fs::write(root.join("功能 A.txt"), "data").unwrap();
    fs::write(root.join(".env.local"), "secret").unwrap();
    git(path, &["add", "-f", "--", "功能 A.txt", ".env.local"]);
    git(path, &["commit", "-qm", "Add import", "-m", "body must not appear"]);
    let first = git(path, &["rev-parse", "HEAD"]);
    git(path, &["mv", "功能 A.txt", "功能 B.txt"]);
    git(path, &["commit", "-qm", "Move import"]);
    git(path, &["commit", "--allow-empty", "-qm", "secret=never-print-me"]);
    let head = git(path, &["rev-parse", "HEAD"]);
    fs::write(root.join("dirty.txt"), "unrelated").unwrap();
    let h = collect(path, &head).await.unwrap();
    assert_eq!(h.commits.len(), 3);
    assert!(!h.shallow && !h.truncated);
    assert!(h.commits[0].paths.is_empty() && h.commits[0].subject.is_empty());
    assert_eq!(h.commits[1].paths, ["功能 A.txt", "功能 B.txt"]);
    assert_eq!(h.commits[2].paths, ["功能 A.txt"]);
    assert_eq!(h.commits[2].omitted, 1);
    assert_eq!(h.commits[2].subject, "Add import");
    assert!(collect(path, &first).await.is_err());
    assert!(collect(path, "--all").await.is_err());
}

#[test]
fn first_parent_order_shallow_boundaries_and_limits_are_explicit() {
    let head = "a".repeat(40);
    let parent = "b".repeat(40);
    let other = "c".repeat(40);
    let raw = format!("\0{head}\x0012\0{parent} {other}\0Merge\0\nsrc/main.go\0\0{parent}\x0011\0\0Root\0\nold.txt\0");
    let h = parse(raw.as_bytes(), &head, true).unwrap();
    assert_eq!(h.commits[0].paths, ["src/main.go"]);
    assert_eq!(h.commits[1].id, parent);
    assert_eq!(h.commits[1].omitted, 1);
    assert!(h.commits[1].paths.is_empty());
    assert!(parse(raw.as_bytes(), &other, false).is_none());
    assert!(parse(&raw.as_bytes()[..raw.len() - 1], &head, false).is_none());
    let mut chain = String::new();
    for n in 0..=LIMIT {
        chain.push_str(&format!("\0{n:040x}\x001\0{:040x}\0Empty\0", n + 1));
    }
    let bounded = parse(chain.as_bytes(), &"0".repeat(40), false).unwrap();
    assert!(bounded.truncated);
    assert_eq!(bounded.commits.len(), LIMIT);
}

#[test]
fn sensitive_or_unreadable_headers_and_names_never_reach_the_view() {
    for bad in ["password: hunter2", "url https://invalid", "恶意\u{202e}标题", "key ghp_abcdef"] {
        assert!(subject(bad.as_bytes()).is_empty());
    }
    for bad in [b".env".as_slice(), b"docs/\xff.rs", b"../file", b"one\ntwo", b"secrets/key.json"] {
        assert!(visible(bad).is_none());
    }
}
