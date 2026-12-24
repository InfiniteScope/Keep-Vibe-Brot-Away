//! Abrupt stops without a write checkpoint. The parent chooses a delay
//! after each boot, never the operation or file that should be in progress.
//! An independent, append-only witness lives outside the tested profile.
use super::*;

const CYCLES: usize = 96;
const RECEIPTS: &str = "receipts";
const CHECKED: &str = "checked";

fn card(i: u64) -> Card {
    Card {
        id: format!("sequence-{i}"),
        kind: "awareness".into(),
        status: "pending".into(),
        created_at: now_ts(),
        severity: "info".into(),
        theme: format!("topic-{i}"),
        project_path: PROJECT.into(),
        text: format!("{i} · {}", "跨进程写入后重新核对每条记录。".repeat(8 + (i % 37) as usize)),
        ..Default::default()
    }
}

fn answer(i: u64) -> String {
    format!("已确认第 {i} 项")
}

fn check(core: &Core) -> u64 {
    let s = &core.stats;
    let (cards, answers) = (s.total_cards_created + s.cards_created, s.total_answers + s.answers);
    let view = core.stats_info().total;
    assert_eq!((view.cards_created, view.answers, view.cards_evidence), (cards, answers, cards));
    assert!(cards == answers || cards == answers + 1);
    assert_eq!(core.pending().count() as u64, cards - answers);
    if let Some(row) = core.pending().next() {
        let expected = card(answers);
        assert_eq!((&row.id, &row.text), (&expected.id, &expected.text));
    }
    let kept = answers.min(queue::HISTORY_MAX as u64);
    assert_eq!(core.history.len() as u64, kept);
    for (i, row) in (answers - kept..answers).zip(&core.history) {
        let expected = card(i);
        assert_eq!((&row.id, &row.text), (&expected.id, &expected.text));
        assert_eq!(row.status, "answered");
        assert_eq!(row.answer, answer(i));
    }
    cards + answers
}

pub(super) fn run(req: &Request, dir: &Path, core: &mut Core) -> String {
    let mut progress = check(core);
    assert_clean(dir);
    let mut witness = fs::OpenOptions::new().append(true).open(RECEIPTS).unwrap();
    let known = witness.metadata().unwrap().len();
    // One synchronous operation can be committed but still awaiting its
    // receipt. An acknowledged step can never disappear on the next boot.
    assert!(progress == known || progress == known + 1, "committed={progress} witnessed={known}");
    if progress > known {
        witness.write_all(b"r").unwrap();
        witness.sync_all().unwrap();
    }
    if matches!(req.action, Action::Inspect) {
        return progress.to_string();
    }
    let start = Instant::now();
    fs::File::create_new(req.marker(CHECKED)).unwrap();
    // This bound also stops the writer if the parent itself disappears.
    while start.elapsed() < Duration::from_secs(10) {
        let i = progress / 2;
        if progress.is_multiple_of(2) {
            queue::test_insert(core, dir, card(i)).unwrap();
        } else {
            queue::test_answer(core, dir, &card(i).id, Some(&answer(i))).unwrap();
        }
        progress += 1;
        witness.write_all(b"a").unwrap();
        witness.sync_all().unwrap();
    }
    panic!("test parent failed to interrupt this writer");
}

pub(super) fn exercise() {
    let mut lab = Lab::new();
    let receipts = lab.root.path().join(RECEIPTS);
    fs::File::create_new(&receipts).unwrap();
    let (mut journals, mut temporaries) = (0, 0);
    // Deterministic delays, uncontrolled filesystem timing. Report what was
    // on disk after each stop, without assuming a particular distribution.
    let mut seed = 20261224_u64;
    for _ in 0..CYCLES {
        let mut worker = lab.one(Action::TimedWrite, None);
        assert!(worker.wait(Some(CHECKED)));
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        std::thread::sleep(Duration::from_micros(250 + seed % 42000));
        worker.stop_child();
        let entries = fs::read_dir(lab.profile()).unwrap().map(|f| f.unwrap().file_name()).collect_vec();
        journals += usize::from(entries.iter().any(|f| f == ".kvba-resolution.json"));
        temporaries += usize::from(entries.iter().any(|f| f.to_string_lossy().ends_with(".tmp")));
    }
    let committed = lab.one(Action::Inspect, None).finish().parse::<usize>().unwrap();
    let bytes = fs::read(receipts).unwrap();
    let acknowledged = bytes.iter().filter(|&&b| b == b'a').count();
    let recovered = bytes.iter().filter(|&&b| b == b'r').count();
    assert!(acknowledged > 0 && recovered <= CYCLES);
    assert_eq!((committed, bytes.len()), (acknowledged + recovered, committed));
    let counts = COUNTS.take();
    assert_eq!((counts.started, counts.finished, counts.killed), (CYCLES + 1, 1, CYCLES));
    println!(
        "kvba-timers {}",
        json!({
            "started": counts.started, "finished": counts.finished, "killed": counts.killed,
            "committed": committed, "acknowledged": acknowledged, "recovered": recovered,
            "journals": journals, "temporaries": temporaries
        })
    );
}
