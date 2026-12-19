use super::*;
use review::{Item, Kind, Review, Source};

fn changed(n: usize, kinds: &[Kind]) -> WorkUnit {
    let mut u = unit(n, "src/private/Settings.vue");
    let mut review = Review::default();
    for &kind in kinds {
        let source = Source { path: u.change_set.files[0].path.clone(), line: Some(3), detail: "sk-FAKE".into() };
        review.page.items.push(Item {
            kind,
            title: "private staging".into(),
            impact: "secret".into(),
            check: "private test".into(),
            sources: vec![source],
        });
    }
    u.change_set.review = Some(review);
    u
}

#[test]
fn one_topic_has_several_distinct_probes_shared_with_cards_and_never_leaks_evidence() {
    let u = changed(1, &[Kind::Display, Kind::Action, Kind::ReadingFilter, Kind::Visibility, Kind::Display]);
    let mut page = u.change_set.complete_review().unwrap().page.clone();
    page.present();
    assert_eq!(page.items[0].kind, Kind::ReadingFilter);
    let desktop = page.focus[0].as_ref().unwrap();
    let (service, dir) = (Briefings::default(), tempfile::tempdir().unwrap());
    let p = project_for(&service, &dir, &snap(vec![u]));
    let book = p.view().unwrap();
    assert_eq!(book.items.len(), 1);
    assert_eq!(book.questions.len(), 4);
    let now = book.items[0].updated_at;
    let id = Identity::desktop();
    let mut session = Session::confirm(KEY, id.clone()).unwrap();
    let listing = session.reply(&id, &book, "今日简报", now).unwrap();
    let detail = session.reply(&id, &book, "详情1", now).unwrap();
    assert!(listing.contains("今天有 4 条") && listing.contains("两个项目都叫 api"));
    assert!(listing.contains(&format!("1. {}", desktop.question)));
    for proof in [&desktop.question, &desktop.fact, &desktop.risk, &desktop.check] {
        assert!(detail.contains(proof));
    }
    for text in [listing, detail] {
        assert!(!contains_any(&text, &["Settings.vue", "sk-FAKE", "secret", "private", "检查结果未知", "相关文件"]));
    }
    let stored = std::fs::read_to_string(p.directory.join(STORE)).unwrap();
    assert!(!stored.contains(&desktop.question) && !stored.contains("questions"));
    let mut stale = (*book).clone();
    stale.questions.clear();
    assert_eq!(session.reply(&id, &stale, "详情1", now).unwrap(), REFRESH);
}

#[test]
fn learning_off_and_changed_evidence_invalidate_old_numbers_including_repeated_pages() {
    let mut u = changed(1, &[Kind::Action]);
    u.mode = WorkUnitMode::Learning;
    let (service, dir) = (Briefings::default(), tempfile::tempdir().unwrap());
    let p = project_for(&service, &dir, &snap(vec![u.clone()]));
    let mut book = (*p.view().unwrap()).clone();
    let now = book.items[0].updated_at;
    let id = Identity::desktop();
    let mut session = Session::confirm(KEY, id.clone()).unwrap();
    assert!(session.reply(&id, &book, "最近简报", now).unwrap().contains("最近 0 条"));
    book.preferences.learning = true;
    assert!(session.reply(&id, &book, "最近简报", now).unwrap().contains("没作答"));
    assert!(session.reply(&id, &book, "详情1", now).unwrap().contains("答题次数"));
    book.preferences.learning = false;
    for cmd in ["详情1", "重发本页"] {
        assert_eq!(session.reply(&id, &book, cmd, now).unwrap(), REFRESH);
    }
    book.preferences.learning = true;
    u.change_set.review.as_mut().unwrap().page.items[0].sources[0].line = Some(7);
    book.questions = questions(&snap(vec![u]), &BTreeMap::new());
    assert_eq!(session.reply(&id, &book, "详情1", now).unwrap(), REFRESH);
    assert!(session.reply(&id, &book, "待确认", now).unwrap().contains("0 条待确认"));
}

#[test]
fn a_later_empty_turn_on_the_same_head_does_not_hide_the_original_window() {
    let mut first = changed(1, &[Kind::PrivateRecipient, Kind::ReplyOrder, Kind::AccountSwitch]);
    first.agent = crate::codex::EMITTER.into();
    first.change_set.base_ref = Some("a".repeat(40));
    first.change_set.files.clear();
    let mut page = std::mem::take(&mut first.change_set.review.as_mut().unwrap().page);
    page.committed = Some(serde_json::from_value(json!({"head":"a".repeat(40),"at":first.end_at,"count":3})).unwrap());
    let mut later = first.clone();
    later.id = "wu_bbbbbbbbbbbbbbbb".into();
    later.start_at += 60;
    later.end_at += 60;
    let windows = recovery::candidates([&later, &first].into_iter(), KEY);
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].id, first.id);
    let original = snap(vec![first.clone(), later]);
    let recovered = BTreeMap::from([(first.id.clone(), page.clone())]);
    let expected = questions(&original, &recovered);
    assert_eq!(expected.len(), 3);
    assert!(model::rebuild(&original, &[], None).is_empty());
    first.change_set.review.as_mut().unwrap().page = page;
    assert!(questions(&snap(vec![first.clone()]), &BTreeMap::new()) == expected);
    first.change_set.base_ref = Some("b".repeat(40));
    assert!(questions(&snap(vec![first.clone()]), &recovered).is_empty());
    first.change_set.base_ref = Some("a".repeat(40));
    first.change_set.collection_error = Some("incomplete".into());
    assert!(questions(&snap(vec![first]), &recovered).is_empty());
}
