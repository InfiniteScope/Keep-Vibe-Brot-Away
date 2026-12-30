use super::*;
use crate::briefing::tests::{KEY, mobile::changed, snap, unit};
use review::Kind;

fn session() -> (Session, Identity) {
    let id = Identity::desktop();
    (Session::confirm(KEY, id.clone()).unwrap(), id)
}

fn sample() -> (Book, Time) {
    let mut book = Book::new(KEY);
    let data = snap(vec![unit(1, "private/login.rs"), unit(2, "db.rs")]);
    book.items = model::rebuild(&data, &[], None);
    let now = book.items[0].updated_at;
    (book, now)
}

#[test]
fn explicit_opt_in_and_private_identity_before_any_follow_up() {
    let (mut book, now) = sample();
    let (mut s, id) = session();
    for cmd in ["最近简报", "详情1"] {
        assert!(s.reply(&id, &book, cmd, now).is_some());
    }
    assert_eq!(s.reply(&id, &book, "怎么验证", now), None);
    book.qq_options.dialogue = true;
    assert_eq!(s.reply(&id, &book, "怎么验证", now).unwrap(), SELECT);
    s.reply(&id, &book, "最近简报", now).unwrap();
    s.reply(&id, &book, "详情1", now).unwrap();
    let other = Identity { sender: "another".into(), ..id.clone() };
    assert!(s.reply(&other, &book, "有什么影响？", now).is_none());
    assert!(s.reply(&id, &Book::new("7654321076543210"), "怎么验证", now).is_none());
    let action = s.reply(&id, &book, "怎么验证", now).unwrap();
    assert!(!contains_any(&action, &["private", ".rs", "sk-FAKE", "wu_"]));
    assert_eq!(s.dialogue.active.as_ref().unwrap().history.len(), 1);
    assert!(s.reply(&id, &book, "源码怎么写的？", now).unwrap().contains("具体实现"));
    assert!(s.dialogue.request.is_none());
    book.qq_options.dialogue = false;
    assert!(s.reply(&id, &book, "现在呢", now).is_none());
    assert!(s.dialogue.active.is_none());
}

#[test]
fn dialogue_follows_exact_row_and_keeps_only_this_topics_last_three_turns() {
    let (mut book, now) = sample();
    book.qq_options.dialogue = true;
    book.qq_options.source = true;
    let (mut s, id) = session();
    s.reply(&id, &book, "最近简报", now).unwrap();
    s.reply(&id, &book, "详情１", now).unwrap();
    let anchor = s.directory.as_ref().unwrap().list[0].clone();
    let item = book.items.iter().find(|item| anchor.matches(item)).unwrap();
    for (question, expected) in [
        ("这次改动有什么影响？", item.feed_reading().impact),
        ("依据是什么？", &item.feed_reading().evidence_summary),
        ("怎么验证？", &item.feed_reading().next_action),
        ("现在呢？", item.check_sentence()),
    ] {
        assert!(s.reply(&id, &book, question, now).unwrap().contains(expected));
        assert!(s.dialogue.request.is_none());
    }
    let local = s.reply(&id, &book, "那之前是怎么做的？", now).unwrap();
    assert!(local.contains("依据") && local.contains("检查") && !local.contains(" / "));
    let r = s.dialogue.request.as_ref().unwrap();
    assert_eq!(r.unit, item.source_refs[0]);
    assert_eq!(r.history.len(), 3);
    assert_eq!(r.history[0].0, "依据是什么？");
    assert_eq!(r.history[2].0, "现在呢？");
    s.reply(&id, &book, "详情2", now).unwrap();
    s.reply(&id, &book, "这块是怎么实现的？", now).unwrap();
    let r = s.dialogue.request.as_ref().unwrap();
    assert!(r.history.is_empty());
    assert_ne!(r.unit, item.source_refs[0]);
    book.items.iter_mut().find(|i| i.source_refs[0] == r.unit).unwrap().revision += 1;
    assert_eq!(s.reply(&id, &book, "这块是怎么实现的？", now).unwrap(), STALE);
    assert!(s.dialogue.request.is_none() && s.dialogue.active.is_none());
}

#[test]
fn pushed_topics_require_delivery_and_do_not_take_over_the_current_conversation() {
    let mut book = Book::new(KEY);
    let data = snap(vec![changed(1, 1_800_000_000, Kind::Display), changed(2, 1_800_001_000, Kind::Action)]);
    book.items = model::rebuild(&data, &[], None);
    book.questions = questions(&data, &BTreeMap::new());
    book.mobile = mobile::build(&data, &book.items);
    let now = Time::from_timestamp(1_800_002_000, 0).unwrap();
    let p = Project::new(KEY.into(), PathBuf::new());
    let (mut s, id) = session();
    let (first, second) = (&book.mobile[0], &book.mobile[1]);
    assert!(s.note_push(&book, &[first], now).is_empty());
    book.qq_options.dialogue = true;
    let mut sent = s.clone();
    let first_code = sent.note_push(&book, &[first], now).remove(0);
    let cmd = format!("问 {first_code}");
    assert_eq!(s.reply(&id, &book, &cmd, now).unwrap(), STALE);
    s = sent;
    s.recheck(&p, &book, now);
    assert!(s.reply(&id, &book, "怎么验证", now).unwrap().contains(&first.reading.next_action));
    let second_code = s.note_push(&book, &[second], now).remove(0);
    assert_ne!(first_code, second_code);
    assert!(s.reply(&id, &book, "为什么？", now).unwrap().contains(&first.reading.title));
    let switch = format!("问 {} 怎么验证", second_code.to_lowercase());
    assert!(s.reply(&id, &book, &switch, now).unwrap().contains(&second.reading.next_action));
    assert!(s.reply(&id, &book, &cmd, now).unwrap().contains(&first.reading.title));
    s.reply(&id, &book, "最近简报", now).unwrap();
    let detail = s.reply(&id, &book, "详情1", now).unwrap();
    s.note_push(&book, &[second], now);
    let follow = s.reply(&id, &book, "有什么风险？", now).unwrap();
    assert!(detail.contains(follow.lines().next().unwrap()));
    assert!(!contains_any(&follow, &["sk-FAKE", "private/", "wu_", ".vue"]));
    // Same GUID, different released wording. Old handles cannot expose it.
    book.mobile[0].reading.title.push_str("changed");
    s.recheck(&p, &book, now);
    assert_eq!(s.reply(&id, &book, &cmd, now).unwrap(), STALE);
}

#[test]
fn expiry_is_idle_based_and_grant_revision_or_exit_forget_all_turns() {
    let (mut book, now) = sample();
    book.qq_options.dialogue = true;
    let (mut s, id) = session();
    let open = |s: &mut Session, b: &Book| {
        s.reply(&id, b, "最近简报", now).unwrap();
        s.reply(&id, b, "详情1", now).unwrap();
    };
    open(&mut s, &book);
    for elapsed in [9, 18] {
        assert_ne!(s.reply(&id, &book, "怎么验证", now + chrono::Duration::minutes(elapsed)).unwrap(), SELECT);
    }
    assert_eq!(s.reply(&id, &book, "怎么验证", now + chrono::Duration::minutes(28)).unwrap(), SELECT);
    open(&mut s, &book);
    book.qq_revision = Some(nonce());
    assert_eq!(s.reply(&id, &book, "怎么验证", now).unwrap(), SELECT);
    open(&mut s, &book);
    s.reply(&id, &book, "结束追问", now).unwrap();
    assert_eq!(s.reply(&id, &book, "怎么验证", now).unwrap(), SELECT);
}

#[test]
fn natural_questions_route_to_read_only_research_and_other_chat_is_ignored() {
    let (mut book, now) = sample();
    book.qq_options.dialogue = true;
    book.qq_options.model = true;
    let (mut s, id) = session();
    s.reply(&id, &book, "最近简报", now).unwrap();
    s.reply(&id, &book, "详情1", now).unwrap();
    for q in [
        "为什么要引入 Redis？",
        "那之前是怎么做的？",
        "那 Redis 挂了会怎么样？",
        "这样设计合理吗？",
        "有没有更好的方案？",
        "有替代方案吗？",
        "设计取舍",
        "之前怎么做的",
        "这块怎么实现的",
    ] {
        let response = s.reply(&id, &book, q, now).unwrap();
        assert!(response.contains("依据") && response.contains("检查"), "{q}");
        assert_eq!(s.dialogue.request.as_ref().unwrap().question, q);
    }
    let history = s.dialogue.active.as_ref().unwrap().history.clone();
    for q in ["帮助我打车", "明天天气怎么样？", "这次晚饭吃什么", "帮我记住这个设计", "详情 1; echo test", "代码怎么实现 sk-FAKE", "启动 Agent"]
    {
        assert!(s.reply(&id, &book, q, now).is_none(), "{q}");
        assert!(s.dialogue.request.is_none());
    }
    assert_eq!(s.dialogue.active.as_ref().unwrap().history, history);
}

#[test]
fn open_questions_require_explicit_address_and_do_not_bypass_screening() {
    let (mut book, now) = sample();
    book.qq_options.dialogue = true;
    book.qq_options.model = true;
    let (mut s, id) = session();
    let open = "三台机器同时抢最后一张票，能保证只卖一张吗？";
    let prompt = format!("追问 {open}");
    assert_eq!(s.reply(&id, &book, &prompt, now).unwrap(), SELECT);
    s.reply(&id, &book, "最近简报", now).unwrap();
    s.reply(&id, &book, "详情1", now).unwrap();
    for text in [open, "以前怎么做饭？", "追问 记住这个项目", "追问 这是我的密码吗？", "追问：sk-FAKE 能公开吗？"]
    {
        assert!(s.reply(&id, &book, text, now).is_none(), "{text}");
        assert!(s.dialogue.request.is_none());
    }
    s.reply(&id, &book, &prompt, now).unwrap();
    assert_eq!(s.dialogue.request.as_ref().unwrap().question, open);
    assert!(s.dialogue.request.as_ref().unwrap().history.is_empty());
    let data = snap(vec![changed(1, 1_800_000_000, Kind::Display)]);
    book.mobile = mobile::build(&data, &model::rebuild(&data, &[], None));
    let item = &book.mobile[0];
    let code = s.note_push(&book, &[item], now).remove(0);
    assert!(s.has_push(&code, &item.id));
    assert!(!s.has_push(&code, "wrong-edition"));
    s.reply(&id, &book, &format!("问 {code} {open}"), now).unwrap();
    let req = s.dialogue.request.as_ref().unwrap();
    assert_eq!(req.question, open);
    assert_eq!(req.unit, item.unit);
    assert!(req.history.is_empty());
    assert_eq!(s.reply(&id, &book, &format!("问 {code} {open}"), now + chrono::Duration::minutes(10)).unwrap(), STALE);
    assert!(!s.has_push(&code, &item.id));
}

#[test]
fn newer_status_is_local_only_for_the_same_visible_id_and_unit() {
    let (mut book, now) = sample();
    book.qq_options.dialogue = true;
    book.qq_options.model = true;
    let (mut s, id) = session();
    s.reply(&id, &book, "最近简报", now).unwrap();
    s.reply(&id, &book, "详情1", now).unwrap();
    s.reply(&id, &book, "为什么这样改", now).unwrap();
    let mark = s.directory.as_ref().unwrap().list[0].clone();
    let item = book.items.iter_mut().find(|i| mark.matches(i)).unwrap();
    item.revision += 1;
    item.verification = Verification::Passed;
    let expected = item.check_sentence();
    let answer = s.reply(&id, &book, "现在呢", now).unwrap();
    assert!(answer.contains("状态已更新") && answer.contains(expected));
    assert!(s.dialogue.request.is_none());
    assert_eq!(s.dialogue.active.as_ref().unwrap().history.len(), 1);
    assert_eq!(s.reply(&id, &book, "详情1", now).unwrap(), REFRESH);
    let item = book.items.iter_mut().find(|i| i.brief_id == mark.brief_id).unwrap();
    item.revision += 1;
    item.source_refs[0] = "wu_00000000000000ff".into();
    assert_eq!(s.reply(&id, &book, "现在呢", now).unwrap(), STALE);
    assert!(s.dialogue.request.is_none());
}

#[test]
fn correction_to_a_delivered_failure_drops_the_original_history() {
    let mut book = Book::new(KEY);
    book.qq_options.dialogue = true;
    book.qq_options.model = true;
    let mut failed = unit(1, "");
    crate::briefing::tests::add_check(&mut failed, TestStatus::Failed);
    let data = snap(vec![failed]);
    book.mobile = mobile::build(&data, &model::rebuild(&data, &[], None));
    let p = Project::new(KEY.into(), PathBuf::new());
    let now = book.mobile[0].due;
    let (mut s, id) = session();
    s.note_push(&book, &[&book.mobile[0]], now);
    s.reply(&id, &book, "为什么", now).unwrap();
    let e = &mut book.mobile[0];
    assert_eq!(e.category, "待确认");
    e.category = "已复查";
    e.reading.title = "已按原命令复查通过".into();
    e.reading.summary = "原失败项已通过。".into();
    s.recheck(&p, &book, now);
    let update = s.reply(&id, &book, "现在呢", now).unwrap();
    assert!(update.contains("已按原命令复查通过") && update.contains("状态已更新"));
    assert!(s.dialogue.request.is_none());
    assert_eq!(s.dialogue.active.as_ref().unwrap().history.len(), 1);
}
