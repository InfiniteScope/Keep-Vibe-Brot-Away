use super::*;
use crate::state::{load_persisted, read_json, write_json};

fn fixture(dir: &Path) -> Core {
    let mut core = Core::empty(Settings::default());
    for id in ["target", "later", "has \"quotes\""] {
        let card = Card {
            id: id.into(),
            status: "pending".into(),
            text: format!("private text {id}"),
            theme: format!("topic-{id}"),
            created_at: now_ts(),
            ..Default::default()
        };
        core.cooldowns.touch_asked(&card.theme, card.created_at);
        core.queue.push_back(card);
    }
    core.stats.answers = 4;
    core.stats.unsatisfied = 1;
    core.cooldowns.note_answer("topic-target", true, now_ts());
    save_core_locked(dir, &mut core);
    core
}

fn interrupted(dir: &Path, mute: bool) -> Staged {
    let mut core = fixture(dir);
    let mut card = core.queue.front().unwrap().clone();
    let action = if mute {
        card.status = "dismissed".into();
        card.answer = "不再问这类".into();
        Resolution::Mute
    } else {
        card.status = "answered".into();
        card.answer = "不满意 private answer".into();
        Resolution::Answer(card.answer.clone())
    };
    let staged = stage(&mut core, dir, &card, &action).unwrap().0;
    let record = fs::read_to_string(dir.join(MARKER)).unwrap();
    for private in ["private", "topic-", "target", "不满意", "不再问这类"] {
        assert!(!record.contains(private));
    }
    staged
}

#[test]
fn interrupted_answer_and_mute_replay_once_including_repeated_recovery() {
    for mute in [false, true] {
        for count in 0..=4 {
            let temp = tempfile::tempdir().unwrap();
            let dir = temp.path();
            let tx = interrupted(dir, mute);
            let targets = [("history.json", tx.history), ("queue.json", tx.queue), ("cooldown.json", tx.cooldown), ("stats.json", tx.stats)];
            let original = targets.iter().map(|(name, _)| fs::read(dir.join(name)).unwrap()).collect_vec();
            for (name, bytes) in targets.iter().take(count) {
                fs::write(dir.join(name), bytes).unwrap();
            }
            for _ in 0..3 {
                let core = load_persisted(dir).unwrap().0;
                let committed = count > 0;
                assert_eq!(core.history.len(), usize::from(committed));
                assert_eq!(core.queue.len(), 3 - usize::from(committed));
                assert_eq!(core.cooldowns.is_muted("topic-target", now_ts()), committed);
                assert_eq!(core.stats.answers, 4 + u64::from(committed && !mute));
                assert_eq!(core.stats.unsatisfied, 1 + u64::from(committed && !mute));
                for ((name, bytes), old) in targets.iter().zip(&original) {
                    assert_eq!(fs::read(dir.join(name)).unwrap().as_slice(), if committed { bytes } else { old });
                }
                assert!(!dir.join(MARKER).exists());
            }
        }
    }
}

#[test]
fn incomplete_transaction_never_overwrites_an_unrecognized_file() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let tx = interrupted(dir, false);
    fs::write(dir.join("history.json"), tx.history).unwrap();
    let names = [MARKER, "history.json", "queue.json", "cooldown.json", "stats.json"];
    let read = || names.map(|name| fs::read(dir.join(name)).unwrap());
    for name in names {
        let original = fs::read(dir.join(name)).unwrap();
        fs::write(dir.join(name), "{}").unwrap();
        let before = read();
        assert!(load_persisted(dir).is_err(), "{name}");
        assert_eq!(read(), before, "{name}");
        fs::write(dir.join(name), original).unwrap();
    }
    let path = dir.join(MARKER);
    let original = fs::read(&path).unwrap();
    let mut record: Journal = serde_json::from_slice(&original).unwrap();
    record.totals.answers = 99;
    write_json(&path, &record).unwrap();
    let before = read();
    assert!(load_persisted(dir).is_err());
    assert_eq!(read(), before);
    fs::write(path, original).unwrap();
    assert_eq!(load_persisted(dir).unwrap().0.stats.answers, 5);
}

#[test]
fn background_saves_cannot_supersede_a_pending_recovery() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let tx = interrupted(dir, false);
    fs::write(dir.join("history.json"), &tx.history).unwrap();
    let mut stale = Core::empty(Settings::default());
    restore_cards(&mut stale, dir, now_ts());
    stale.queue.clear();
    stale.stats.answers = 99;
    save_core_locked(dir, &mut stale);
    assert!(stale.card_files.warning().is_some());
    assert!(dir.join(MARKER).exists());
    let core = load_persisted(dir).unwrap().0;
    assert_eq!(core.stats.answers, 5);
    assert_eq!(core.pending().count(), 2);
}

#[test]
fn changed_metrics_are_checked_before_committing_and_without_losing_user_input() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let mut core = fixture(dir);
    let action = || Resolution::Answer("不满意".into());
    for name in ["stats.json", "cooldown.json"] {
        let path = dir.join(name);
        let original = fs::read(&path).unwrap();
        fs::write(&path, b"external").unwrap();
        assert!(queue::resolve(&mut core, dir, "target", action()).is_err());
        save_metrics(dir, &mut core);
        assert_eq!(fs::read(&path).unwrap(), b"external");
        assert!(!dir.join(MARKER).exists());
        assert!(core.history.is_empty());
        assert_eq!(core.stats.answers, 4);
        assert_eq!(core.pending().count(), 3);
        fs::write(path, original).unwrap();
    }
    queue::resolve(&mut core, dir, "target", action()).unwrap();
    assert_eq!(load_persisted(dir).unwrap().0.stats.answers, 5);
}

#[test]
fn damaged_metrics_are_backed_up_before_repair() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    fixture(dir);
    for name in ["stats", "cooldown"] {
        fs::write(dir.join(format!("{name}.json")), b"{").unwrap();
    }
    let mut core = load_persisted(dir).unwrap().0;
    queue::resolve(&mut core, dir, "target", Resolution::Answer("满意".into())).unwrap();
    for name in ["stats", "cooldown"] {
        assert_eq!(fs::read(dir.join(format!("{name}.invalid-{}.json", short_id(b"{", 16)))).unwrap(), b"{");
    }
    let restored = load_persisted(dir).unwrap().0;
    assert_eq!(restored.stats.answers, 1);
    assert_eq!(restored.pending().count(), 2);
}

#[test]
fn recovery_rechecks_the_backup_before_replacing_damaged_stats() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    fixture(dir);
    let damaged = b"{\n  ";
    fs::write(dir.join("stats.json"), damaged).unwrap();
    let mut core = load_persisted(dir).unwrap().0;
    let mut card = core.queue[0].clone();
    card.status = "answered".into();
    card.answer = "满意".into();
    let tx = stage(&mut core, dir, &card, &Resolution::Answer(card.answer.clone())).unwrap().0;
    fs::write(dir.join("history.json"), &tx.history).unwrap();

    let backup = dir.join(format!("stats.invalid-{}.json", short_id(damaged, 16)));
    assert_eq!(fs::read(&backup).unwrap(), damaged);
    fs::write(&backup, b"other").unwrap();
    let files = [MARKER, "history.json", "queue.json", "cooldown.json", "stats.json"];
    let snapshot = || files.map(|name| fs::read(dir.join(name)).unwrap());
    let before = snapshot();
    assert!(load_persisted(dir).is_err());
    assert_eq!(snapshot(), before);
    assert_eq!(fs::read(&backup).unwrap(), b"other");

    fs::remove_file(&backup).unwrap();
    for _ in 0..2 {
        let restored = load_persisted(dir).unwrap().0;
        assert_eq!(fs::read(&backup).unwrap(), damaged);
        assert_eq!(fs::read(dir.join("stats.json")).unwrap(), tx.stats);
        assert_eq!(restored.stats.answers + restored.stats.total_answers, 1);
        assert_eq!(restored.pending().count(), 2);
        assert!(!dir.join(MARKER).exists());
    }
}

#[test]
fn recovering_foreign_presentation_fields_preserves_unrelated_raw_cards() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let mut original = fixture(dir);
    let path = dir.join("queue.json");
    original.queue[1].review = Some(Default::default());
    let mut rows = json!(&original.queue);
    rows[1]["review"]["focus"] = json!([{"derived":"ignored"}]);
    rows[1]["laterField"] = json!({"keep":[1,2]});
    rows[2].as_object_mut().unwrap().remove("optimizedPrompt");
    let pretty = serde_json::to_vec_pretty(&rows).unwrap();
    fs::write(&path, &pretty).unwrap();

    let mut core = load_persisted(dir).unwrap().0;
    let mut card = core.queue[0].clone();
    card.status = "answered".into();
    card.answer = "满意".into();
    let action = Resolution::Answer(card.answer.clone());
    let staged = stage(&mut core, dir, &card, &action).unwrap().0;
    assert_eq!(fs::read(&path).unwrap(), pretty);
    fs::write(dir.join("history.json"), staged.history).unwrap();
    let restored = load_persisted(dir).unwrap().0;
    assert_eq!(restored.queue.len(), 2);
    assert!(restored.queue[0].review.as_ref().unwrap().focus.is_empty());
    let pending: Value = read_json(&path).unwrap();
    assert_eq!(pending, json!([rows[1], rows[2]]));
    assert_eq!(fs::read(path).unwrap(), staged.queue);
}

#[test]
fn a_day_change_during_recovery_can_only_roll_the_committed_answer_once() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let staged = interrupted(dir, false);
    let path = dir.join(MARKER);
    let mut plan: Journal = read_json(&path).unwrap();
    // Capture the same committed totals on the previous local day.
    plan.totals.date = "2001-01-01".into();
    plan.stats.after = digest(&serde_json::to_vec(&plan.totals).unwrap());
    write_json(&path, &plan).unwrap();
    fs::write(dir.join("history.json"), staged.history).unwrap();
    for _ in 0..3 {
        let mut core = load_persisted(dir).unwrap().0;
        assert_eq!((core.stats.total_answers, core.stats.total_unsatisfied), (5, 2));
        assert_eq!((core.stats.answers, core.stats.unsatisfied), (0, 0));
        save_metrics(dir, &mut core);
    }
}

fn incoming(id: &str) -> Card {
    Card {
        id: id.into(),
        severity: "P0".into(),
        kind: "tips".into(),
        status: "pending".into(),
        theme: format!("theme-{id}"),
        text: format!("new subject {id}"),
        created_at: now_ts(),
        ..Default::default()
    }
}

#[test]
fn insertion_events_see_the_durable_queue_and_origin_counts() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let mut core = Core::empty(Settings::default());
    let events = std::cell::Cell::new(0u64);
    for (source, id) in [(Origin::Evidence(false), "tide"), (Origin::Template, "shore"), (Origin::Llm, "ocean")] {
        let emit = |event: &str, card: &Card| {
            assert_eq!(event, "card:new");
            let restored = load_persisted(dir).unwrap().0;
            let count = events.get() + 1;
            assert_eq!(restored.queue.back().unwrap().id, card.id);
            assert_eq!(restored.stats.cards_created, count);
            assert_eq!(restored.cooldowns.themes[&card.theme].asked_count, 1);
            events.set(count);
        };
        let result = queue::insert(&mut core, incoming(id), Some((dir, source)), &emit);
        assert_eq!(result, InsertOutcome::Inserted);
    }
    assert_eq!(events.get(), 3);
    let stats = load_persisted(dir).unwrap().0.stats;
    assert_eq!((stats.cards_evidence, stats.cards_template, stats.cards_llm), (1, 1, 1));
}

#[test]
fn displaced_card_and_new_item_survive_every_publication_boundary() {
    for count in 0..=5 {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let mut core = fixture(dir);
        core.history.extend((0..HISTORY_MAX).map(|n| Card { id: format!("archived-{n}"), status: "read".into(), ..Default::default() }));
        persist_queue(&mut core, dir).unwrap();
        let mut old = core.queue.front().unwrap().clone();
        old.status = "dismissed".into();
        let card = incoming("incoming");
        let mut cooldown = core.cooldowns.clone();
        cooldown.touch_asked(&card.theme, now_ts());
        let stats = Stats { cards_created: 1, cards_evidence: 1, ..core.stats.clone() };
        let (tx, mixed) = stage_insert(&mut core, dir, &card, Some(&old), &cooldown, &stats).unwrap();
        let marker = fs::read_to_string(dir.join(MARKER)).unwrap();
        assert!(!marker.contains("incoming") && !marker.contains("private text"));
        let targets = [
            ("queue.json", mixed.unwrap()),
            ("history.json", tx.history),
            ("queue.json", tx.queue),
            ("cooldown.json", tx.cooldown),
            ("stats.json", tx.stats),
        ];
        for (name, bytes) in targets.iter().take(count) {
            fs::write(dir.join(name), bytes).unwrap();
        }
        for _ in 0..3 {
            let core = load_persisted(dir).unwrap().0;
            assert!(!dir.join(MARKER).exists());
            let committed = count > 0;
            assert_eq!(core.history.len(), HISTORY_MAX);
            assert_eq!(core.queue.len(), MAX_PENDING);
            assert_eq!(core.stats.cards_created, u64::from(committed));
            assert_eq!(core.stats.cards_evidence, u64::from(committed));
            assert_eq!(core.cooldowns.themes.contains_key(&card.theme), committed);
            assert_eq!(core.pending().any(|c| c.id == card.id), committed);
            assert_eq!(core.pending().any(|c| c.id == old.id), !committed);
            assert_eq!(core.history.iter().filter(|c| c.id == old.id && c.status == "dismissed").count(), usize::from(committed));
            if committed {
                assert_eq!(core.history[0].id, "archived-1");
                assert_eq!(fs::read(dir.join("queue.json")).unwrap(), targets[2].1);
                assert_eq!(fs::read(dir.join("history.json")).unwrap(), targets[1].1);
            }
        }
    }
}

#[test]
fn failed_displacement_emits_nothing_and_preserves_the_queue_for_retry() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let mut core = fixture(dir);
    core.settings.p0_replace_queue = true;
    let events = std::cell::RefCell::new(vec![]);
    let emit = |event: &str, card: &Card| {
        let restored = load_persisted(dir).unwrap().0;
        assert_eq!(restored.queue.back().unwrap().id, "fresh");
        assert_eq!(restored.history[0].id, "target");
        events.borrow_mut().push(format!("{event} {}", card.id));
    };
    let path = dir.join("stats.json");
    let original = fs::read(&path).unwrap();
    fs::write(&path, "{}").unwrap();
    let input = incoming("fresh");
    let delivery = Some((dir, Origin::Evidence(true)));
    assert_eq!(queue::insert(&mut core, input.clone(), delivery, &emit), InsertOutcome::StorageFailed);
    assert!(events.borrow().is_empty());
    assert!(core.card_files.retry_blocked());
    assert!(core.history.is_empty() && core.last_card_at.is_none());
    assert_eq!(core.queue.front().unwrap().id, "target");
    assert!(!core.cooldowns.themes.contains_key(&input.theme));
    assert!(!dir.join(MARKER).exists());
    assert_eq!(core.stats.cards_created, 0);
    fs::write(path, original).unwrap();
    assert_eq!(queue::insert(&mut core, input, delivery, &emit), InsertOutcome::Inserted);
    assert_eq!(events.into_inner(), ["card:dismissed target", "card:new fresh"]);
    assert!(!core.card_files.retry_blocked());
}

#[test]
fn first_card_needs_no_preexisting_files_and_rejects_a_foreign_marker() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let mut core = Core::empty(Settings::default());
    let marker = dir.join(MARKER);
    let large = vec![b' '; MAX_MARKER_BYTES as usize + 1];
    fs::write(&marker, &large).unwrap();
    assert!(load_persisted(dir).is_err());
    assert!(queue::test_insert(&mut core, dir, incoming("tide")).is_err());
    assert!(core.queue.is_empty());
    assert_eq!(fs::read(&marker).unwrap(), large);
    fs::remove_file(marker).unwrap();
    queue::test_insert(&mut core, dir, incoming("tide")).unwrap();
    let restored = load_persisted(dir).unwrap().0;
    assert_eq!(restored.queue[0].id, "tide");
    assert_eq!((restored.stats.cards_created, restored.stats.cards_evidence), (1, 1));
}

#[test]
fn a_committed_delivery_id_stays_retired_after_restart_even_when_text_can_repeat() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let mut core = Core::empty(Settings::default());
    let mut original = incoming("delivery-a");
    original.created_at -= gate::DEDUP_WINDOW_SECS + 60;
    queue::test_insert(&mut core, dir, original.clone()).unwrap();
    queue::resolve(&mut core, dir, &original.id, Resolution::Skip).unwrap();
    let mut core = load_persisted(dir).unwrap().0;
    let source = Some((dir, Origin::Evidence(false)));
    let repeated = Card { text: "changed draft".into(), ..original.clone() };
    assert_eq!(queue::insert(&mut core, repeated, source, &|_, _| panic!("replayed delivery")), InsertOutcome::Duplicate);
    let next = Card { id: "delivery-b".into(), created_at: now_ts(), ..original };
    queue::test_insert(&mut core, dir, next).unwrap();
    let restored = load_persisted(dir).unwrap().0;
    assert_eq!((restored.stats.cards_created, restored.stats.cards_evidence), (2, 2));
    assert_eq!(restored.history[0].id, "delivery-a");
    assert_eq!(restored.queue[0].id, "delivery-b");
}
