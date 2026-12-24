//! Publication, replay and conflict handling for cards and metrics.
use super::*;

pub(super) fn interrupt_writes() {
    interrupted_insertions();
    interrupted_answers();
    competing_answers();
    recovery_conflicts();
}

fn seed(lab: &Lab) {
    let dir = lab.profile();
    let card = |id: &str| Card {
        id: id.into(),
        status: "pending".into(),
        kind: "awareness".into(),
        severity: "info".into(),
        theme: "test".into(),
        project_path: PROJECT.into(),
        text: format!("sample {id}"),
        created_at: now_ts(),
        ..Default::default()
    };
    write_json(dir.join("queue.json"), &[card(ID), card("keep")]).unwrap();
    write_json(dir.join("history.json"), &Vec::<Card>::new()).unwrap();
    write_json(dir.join("stats.json"), &Stats::today()).unwrap();
    write_json(dir.join("cooldown.json"), &CooldownMap::default()).unwrap();
}

fn assert_recovered(lab: &mut Lab, committed: bool) {
    let expected = if committed { "1:1:1" } else { "0:2:0" };
    assert_eq!(lab.one(Action::Restart, None).finish(), expected);
    let (dir, _lease) = lease::acquire(&lab.profile()).unwrap();
    for _ in 0..2 {
        let (core, _) = load_persisted(&dir).unwrap();
        assert_eq!(core.history.len(), usize::from(committed));
        assert!(core.pending().any(|c| c.id == "keep"));
        assert_eq!(core.pending().any(|c| c.id == ID), !committed);
        assert_eq!(core.stats.answers + core.stats.total_answers, u64::from(committed));
        assert_eq!(core.stats.unsatisfied + core.stats.total_unsatisfied, u64::from(committed));
        if committed {
            assert_eq!(core.history[0].answer, ANSWER);
            assert_eq!(core.cooldowns.themes["test"].unsatisfied_streak, 1);
        } else {
            assert!(core.cooldowns.themes.is_empty());
        }
    }
    assert_clean(&dir);
}

fn interrupted_answers() {
    for name in [".kvba-resolution.json", "history.json", "queue.json", "cooldown.json", "stats.json"] {
        for phase in ["synced", "replaced"] {
            let mut lab = Lab::new();
            seed(&lab);
            lab.interrupt(Action::Answer, name, phase);
            let committed = name != ".kvba-resolution.json" && (name != "history.json" || phase == "replaced");
            assert_recovered(&mut lab, committed);
            if !committed {
                assert_eq!(lab.one(Action::Answer, None).finish(), "answered");
                assert_recovered(&mut lab, true);
            }
        }
    }
    // Interrupt recovery itself, then a second recovery. No effect may
    // depend on how many times the machine re-enters the redo path.
    let mut lab = Lab::new();
    seed(&lab);
    lab.interrupt(Action::Answer, "history.json", "replaced");
    lab.interrupt(Action::Restart, "queue.json", "replaced");
    lab.interrupt(Action::Restart, "cooldown.json", "synced");
    lab.interrupt(Action::Restart, "stats.json", "replaced");
    assert_recovered(&mut lab, true);
    println!("answer boundaries=10 interrupted_recovery=3 killed=14 retry_before_commit=3 duplicate_answers=0");
}

// Even a second open after the first writer exits must not apply the
// original answer or extend the mute twice. Stop the winner inside commit.
fn competing_answers() {
    for action in [Action::Answer, Action::Mute] {
        let mut lab = Lab::new();
        seed(&lab);
        let mut winner = None;
        for mut p in lab.start(action.clone(), Some(("history.json", "replaced")), 6) {
            if p.wait(Some(PAUSED)) {
                assert!(winner.replace(p).is_none());
            } else {
                assert_eq!(p.finish(), "busy");
            }
        }
        winner.unwrap().kill_paused();
        let muted = matches!(action, Action::Mute);
        let expected = if muted { "1:1:0" } else { "1:1:1" };
        assert_eq!(lab.one(Action::Restart, None).finish(), expected);
        let dir = lab.profile();
        let snapshot = || ["history", "queue", "stats", "cooldown"].map(|s| fs::read(dir.join(format!("{s}.json"))).unwrap());
        let before = snapshot();
        for retry in [Action::Answer, Action::Mute] {
            assert_eq!(lab.one(retry, None).finish(), "retired");
        }
        assert_eq!(before, snapshot());
        let (core, _) = load_persisted(&lab.profile()).unwrap();
        assert_eq!(core.cooldowns.is_muted("test", now_ts()), muted);
        assert_eq!(core.history[0].id, ID);
        assert_eq!(core.history[0].answer, if muted { "暂停此类 1 小时" } else { ANSWER });
        assert_clean(&lab.profile());
    }
    println!("answer_and_mute contenders=12 commits=2 refused=10 late_replays_refused=4");
}

fn recovery_conflicts() {
    for name in ["queue.json", "history.json", "cooldown.json", "stats.json", ".kvba-resolution.json"] {
        let mut lab = Lab::new();
        seed(&lab);
        lab.interrupt(Action::Answer, "history.json", "replaced");
        let dir = lab.profile();
        let file = dir.join(name);
        let original = fs::read(&file).unwrap();
        fs::write(&file, b"{\"foreign\":true}").unwrap();
        let bytes =
            || ["queue.json", "history.json", "cooldown.json", "stats.json", ".kvba-resolution.json"].map(|f| fs::read(dir.join(f)).unwrap());
        let before = bytes();
        for _ in 0..2 {
            assert_eq!(lab.one(Action::Conflicted, None).finish(), "preserved");
            assert_eq!(bytes(), before);
        }
        // Only the test knows the exact original. Restore it and exercise
        // normal recovery on disk without modifying the pending journal.
        fs::write(file, original).unwrap();
        assert_recovered(&mut lab, true);
    }
    println!("recovery_conflicts files=5 preserved=10 restored=5");
}

pub(super) fn incoming(id: &str) -> Card {
    Card {
        id: id.into(),
        text: format!("unique {id}"),
        status: "pending".into(),
        kind: "tips".into(),
        severity: "P0".into(),
        theme: id.into(),
        created_at: now_ts(),
        ..Default::default()
    }
}

fn insert_profile(replace: bool) -> Lab {
    let lab = Lab::new();
    let dir = lab.profile();
    let mut cards = vec![incoming("one"), incoming("two")];
    if replace {
        cards.push(incoming("three"));
    }
    write_json(dir.join("queue.json"), &cards).unwrap();
    write_json(dir.join("history.json"), &Vec::<Card>::new()).unwrap();
    write_json(dir.join("stats.json"), &Stats::today()).unwrap();
    write_json(dir.join("cooldown.json"), &CooldownMap::default()).unwrap();
    lab
}

fn check_insertion(lab: &mut Lab, replace: bool, committed: bool) {
    let evicted = replace && committed;
    let count = if replace || committed { 3 } else { 2 };
    let expected = format!("{}:{count}:0", usize::from(evicted));
    assert_eq!(lab.one(Action::Restart, None).finish(), expected);
    let (dir, _owner) = lease::acquire(&lab.profile()).unwrap();
    for _ in 0..2 {
        let (core, _) = load_persisted(&dir).unwrap();
        let ids = core.pending().map(|card| card.id.as_str()).collect_vec();
        assert_eq!(ids.len(), count);
        assert_eq!(ids.contains(&"new"), committed);
        assert_eq!(ids.contains(&"one"), !evicted);
        assert!(ids.contains(&"two"));
        assert_eq!(ids.contains(&"three"), replace);
        assert_eq!(core.history.len(), usize::from(evicted));
        if evicted {
            assert_eq!(core.history[0].id, "one");
            assert_eq!(core.history[0].status, "dismissed");
        }
        assert_eq!(core.stats.cards_created + core.stats.total_cards_created, u64::from(committed));
        assert_eq!(core.stats.cards_evidence + core.stats.total_cards_evidence, u64::from(committed));
        assert_eq!(core.cooldowns.themes.get("new").map(|t| t.asked_count), committed.then_some(1));
    }
    let persisted: Vec<Card> = read_json(dir.join("queue.json")).unwrap();
    assert_eq!(persisted.len(), count);
    assert!(persisted.iter().all(|c| c.status == "pending"));
    assert_clean(&dir);
}

fn interrupted_insertions() {
    for replace in [false, true] {
        let mut stops = vec![".kvba-resolution.json", "queue.json", "cooldown.json", "stats.json"];
        if replace {
            stops.push("history.json");
        }
        for file in stops {
            for phase in ["synced", "replaced"] {
                let mut lab = insert_profile(replace);
                lab.interrupt(Action::Insert, file, phase);
                let committed = file != ".kvba-resolution.json" && (file != "queue.json" || phase == "replaced");
                check_insertion(&mut lab, replace, committed);
                if !committed {
                    assert_eq!(lab.one(Action::Insert, None).finish(), "inserted");
                    check_insertion(&mut lab, replace, true);
                }
            }
        }
    }
    let mut lab = insert_profile(true);
    lab.interrupt(Action::Insert, "queue.json", "settled");
    check_insertion(&mut lab, true, true);
    let mut lab = insert_profile(true);
    lab.interrupt(Action::Insert, "queue.json", "replaced");
    lab.interrupt(Action::Restart, "history.json", "replaced");
    lab.interrupt(Action::Restart, "queue.json", "settled");
    lab.interrupt(Action::Restart, "stats.json", "synced");
    check_insertion(&mut lab, true, true);
    println!("insert ordinary=8 replacement=11 killed=23 interrupted_recovery=3 duplicate_cards=0");
}
