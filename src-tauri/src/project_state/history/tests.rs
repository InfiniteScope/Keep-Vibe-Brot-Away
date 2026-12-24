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
    let h = Pending::read(path).await.finish(&head).await.unwrap();
    assert_eq!(h.commits.len(), 3);
    assert!(!h.shallow && !h.truncated);
    assert!(h.commits[0].paths.is_empty() && h.commits[0].subject.is_empty());
    assert_eq!(h.commits[1].paths, ["功能 A.txt", "功能 B.txt"]);
    assert_eq!(h.commits[2].paths, ["功能 A.txt"]);
    assert_eq!(h.commits[2].omitted, 1);
    assert_eq!(h.commits[2].subject, "Add import");
    let view = present(h);
    assert_eq!(view["count"], 3);
    for hidden in ["body must not appear", "never-print-me", ".env.local", "dirty.txt"] {
        assert!(!view.to_string().contains(hidden));
    }
    assert!(view["note"].as_str().unwrap().contains("部分标题"));
    assert!(view.get("rationale").is_none());
    assert!(Pending::read(path).await.finish(&first).await.is_err());
    assert!(Pending::read(path).await.finish("--all").await.is_err());
    let pending = Pending::read(path).await;
    git(path, &["commit", "--allow-empty", "-qm", "Another change"]);
    assert_eq!(pending.finish(&head).await.unwrap_err(), CHANGED);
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

fn view_of(rows: &[(&str, &[&str])]) -> Value {
    let commits = rows
        .iter()
        .enumerate()
        .map(|(n, (title, paths))| Commit {
            id: format!("{n:040x}"),
            at: 1000 + n as i64, // Do not let a skewed clock override first-parent order.
            subject: subject(title.as_bytes()),
            paths: paths.iter().map(|s| s.to_string()).collect(),
            omitted: 0,
        })
        .collect();
    present(History { commits, ..Default::default() })
}

#[test]
fn scope_beats_shared_files_and_docs_do_not_own_product_changes() {
    let rows: &[(&str, &[&str])] = &[
        ("docs(invoice): describe discounts to avoid confusion", &["docs/payments.md"]),
        ("fix(invoice): skip retries to prevent duplicate charges", &["src/Ui.vue", "test/retries.js"]),
        ("feat(profile): new settings", &["src/Ui.vue"]),
        ("feat(invoice): show refund totals", &["src/billing.rs"]),
        ("fix(photos): edit captions", &["tests/album.py"]),
    ];
    let view = view_of(rows);
    let brief = view["brief"].as_str().unwrap();
    assert_eq!(view["order"], json!((0..rows.len()).map(|n| format!("{n:040x}")).collect_vec()));
    assert!(brief.contains("invoice") && brief.contains("profile") && !brief.contains("photos"));
    assert_eq!(view["rationale"], json!({"text":rows[1].0,"commit":format!("{:040x}",1)}));
    let groups = view["groups"].as_array().unwrap();
    assert_eq!(groups[0]["commits"].as_array().unwrap().len(), 2);
    assert!(groups[0]["detail"].as_str().unwrap().contains("3 个路径"));
    assert!(groups[0]["commits"].as_array().unwrap().iter().all(|c| !c["subject"].as_str().unwrap().starts_with("docs")));
    assert_eq!(groups.iter().flat_map(|g| g["commits"].as_array().unwrap()).count(), rows.len());
    assert_eq!(view["highlights"][0]["commits"], json!([format!("{:040x}", 1)]));
    assert_eq!(view["highlights"][1]["commits"], json!([format!("{:040x}", 2)]));
}

#[test]
fn explicit_reasons_remain_commit_quotes_and_ambiguity_is_not_a_decision() {
    let title = "修复（导出）：先校验日期，避免重复生成订单";
    let view = view_of(&[(title, &["src/main.go"])]);
    assert!(view["brief"].as_str().unwrap().contains("先校验日期"));
    assert_eq!(view["rationale"]["text"], title);
    for ambiguous in [
        "move lookup to service",
        "feat(ui): allow search for invoices",
        "feat(ui): do we need to prevent duplicates?",
        "fix(cart): prevent duplicates",
        "fix(cart): update because token is secret",
        "Revert \"fix(cart): retry to avoid lost updates\"",
    ] {
        assert!(view_of(&[(ambiguous, &["src/main.go"])]).get("rationale").is_none(), "{ambiguous}");
    }
    let reverted =
        view_of(&[("revert(storage): remove the cache", &["src/db.rs"]), ("feat(storage): add cache to reduce overhead", &["src/db.rs"])]);
    assert!(reverted.get("rationale").is_none());
    assert!(reverted["brief"].as_str().unwrap().contains("回退"));
}

#[test]
fn paths_are_a_common_scope_not_the_first_filename_or_a_guessed_action() {
    let view = view_of(&[
        ("调整查询", &["README.md", "pkg/report/export/file.py", "pkg/report/data/read.py", "tests/export.py"]),
        ("Fix filters", &["pkg/reporting/main.py", "pkg/report/export/tool.py"]),
    ]);
    assert_eq!(view["groups"][0]["title"], "pkg/report · 1 次提交");
    assert_eq!(view["groups"][1]["title"], "pkg · 1 次提交");
    assert!(view.get("rationale").is_none());
    assert_eq!(view_of(&[])["highlights"], json!([]));
    assert_eq!(view_of(&[])["brief"], "");
}

#[test]
fn recent_summary_does_not_elevate_an_old_feature_over_a_week_of_docs() {
    let mut rows = vec![("docs(guide): improve usage", &["docs/user.md"][..]); 6];
    rows.push(("feat(archive): add backup to reduce data loss", &["archive.rs"]));
    let view = view_of(&rows);
    assert_eq!(view["count"], 7);
    assert!(view["brief"].as_str().unwrap().contains("文档"));
    assert!(!view["highlights"].to_string().contains("backup"));
    assert!(view["groups"].to_string().contains("backup"));
    assert!(view.get("rationale").is_none());
}

#[test]
fn opaque_rows_and_old_reasons_cannot_take_over_the_current_summary() {
    let view = view_of(&[
        ("secret=redacted", &[]),
        ("password not shown", &[]),
        ("feat(route): plot route", &["src/map.rs"]),
        ("fix(route): cache labels to reduce latency", &["src/map.rs"]),
    ]);
    assert_eq!(view["count"], 4);
    assert!(!view.to_string().contains("redacted"));
    assert_eq!(view["highlights"].as_array().unwrap().len(), 1);
    assert_eq!(view["highlights"][0]["commits"], json!([format!("{:040x}", 2)]));
    assert!(view.get("rationale").is_none());
    assert_eq!(view_of(&[("secret=not-displayed", &[])])["brief"], "");
}

#[test]
fn the_brief_preserves_the_latest_action_in_english_or_mixed_language() {
    let title = "reject refunds unless the buyer has a valid receipt and the shop confirms the original payment";
    let current = format!("fix(receipts): {title}");
    let view = view_of(&[
        ("docs: improve setup notes", &["README.md"]),
        ("wip", &["other.js"]),
        (&current, &["sales.rs"]),
        ("feat(stock): list available quantities for all warehouses", &["stock.rs"]),
        ("feat(stock): show shipping dates", &["stock.rs"]),
    ]);
    let brief = view["brief"].as_str().unwrap();
    assert!(brief.contains("receipts") && brief.contains("修复") && brief.contains(title), "{brief}");
    assert!(!brief.contains("stock") && !brief.contains("wip"));
    assert!(view["groups"].to_string().contains("shipping dates"));
    for subject in ["Preview orders before shipping", "读取 GPX 文件后绘制路线", "发送发票前核对金额"] {
        let view = view_of(&[(subject, &[])]);
        let brief = view["brief"].as_str().unwrap();
        assert!(brief.contains(subject) && !brief.contains("范围未明"), "{brief}");
    }
}

#[test]
fn a_revert_or_redaction_cannot_suggest_new_behavior_or_a_reason() {
    let view = view_of(&[
        ("revert: undo the preview", &["src/main.py"]),
        ("feat(reports): automatically email customers to avoid delays", &["reports.py"]),
    ]);
    let brief = view["brief"].as_str().unwrap();
    assert!(brief.contains("回退") && brief.contains("undo the preview") && !brief.contains("email"), "{brief}");
    assert!(!states_reason("提交 1234abcd · revert(reports): email to avoid delays"));
    assert!(states_reason("提交 1234abcd · fix(notices): check totals to avoid duplicate charges"));
    let hidden = view_of(&[("token=do-not-disclose", &["handler.js"])]);
    assert!(!hidden.to_string().contains("do-not-disclose"));
    assert!(hidden["brief"].as_str().unwrap().contains("标题不可用"));
}
