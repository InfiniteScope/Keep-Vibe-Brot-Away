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

// Loading filters duplicate IDs and hides pending copies of retired cards.
// Check the files before the first write on each boot can repair those rows.
fn check_files(dir: &Path, core: &Core, progress: u64) -> anyhow::Result<()> {
    let (cards, answers) = (progress.div_ceil(2), progress / 2);
    for (name, expected) in [("history.json", json!(core.history)), ("queue.json", json!(core.queue)), ("cooldown.json", json!(core.cooldowns))]
    {
        let path = dir.join(name);
        if cards != 0 || path.try_exists()? {
            let raw: serde_json::Value = serde_json::from_slice(&fs::read(path)?)?;
            anyhow::ensure!(raw == expected, "{name} does not match the restored records");
        }
    }
    anyhow::ensure!(core.cooldowns.themes.len() as u64 == cards);
    for i in 0..cards {
        let theme = format!("topic-{i}");
        anyhow::ensure!(core.cooldowns.themes.get(&theme).is_some_and(|row| row.asked_count == 1));
    }
    let path = dir.join("stats.json");
    if cards != 0 || path.try_exists()? {
        // Startup can roll the in-memory date at midnight. Compare totals.
        let raw: Stats = serde_json::from_slice(&fs::read(path)?)?;
        anyhow::ensure!(raw.cards_created + raw.total_cards_created == cards);
        anyhow::ensure!(raw.cards_evidence + raw.total_cards_evidence == cards);
        anyhow::ensure!(raw.answers + raw.total_answers == answers);
    }
    Ok(())
}

#[test]
fn disk_proof_rejects_duplicates_hidden_by_startup() {
    let root = tempfile::tempdir().unwrap();
    let (dir, _lease) = lease::acquire(root.path()).unwrap();
    let mut core = load_persisted(&dir).unwrap().0;
    let first = card(0);
    queue::test_insert(&mut core, &dir, first.clone()).unwrap();
    queue::test_answer(&mut core, &dir, &first.id, Some(&answer(0))).unwrap();
    check_files(&dir, &core, 2).unwrap();
    for (name, rows) in [("history.json", json!([core.history[0], core.history[0]])), ("queue.json", json!([first]))] {
        let path = dir.join(name);
        let original = fs::read(&path).unwrap();
        fs::write(&path, serde_json::to_vec(&rows).unwrap()).unwrap();
        let restored = load_persisted(&dir).unwrap().0;
        assert_eq!(check(&restored), 2);
        assert!(check_files(&dir, &restored, 2).is_err(), "{name}");
        fs::write(path, original).unwrap();
    }
}

pub(super) fn run(req: &Request, dir: &Path, core: &mut Core) -> String {
    let mut progress = check(core);
    check_files(dir, core, progress).unwrap();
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
    let acknowledged_answers = bytes.iter().skip(1).step_by(2).filter(|&&b| b == b'a').count();
    let acknowledged_inserts = acknowledged - acknowledged_answers;
    assert!(acknowledged_inserts > 0 && acknowledged_answers > 0, "missing insert or answer acknowledgements");
    assert!((1..=CYCLES).contains(&recovered) && journals > 0, "no interrupted transaction observed");
    assert_eq!((committed, bytes.len()), (acknowledged + recovered, committed));
    let counts = COUNTS.take();
    assert_eq!((counts.started, counts.finished, counts.killed), (CYCLES + 1, 1, CYCLES));
    println!(
        "kvba-timers {}",
        json!({
            "started": counts.started, "finished": counts.finished, "killed": counts.killed,
            "committed": committed, "acknowledged": acknowledged, "recovered": recovered,
            "acknowledgedInserts": acknowledged_inserts, "acknowledgedAnswers": acknowledged_answers,
            "receipts": std::str::from_utf8(&bytes).unwrap(),
            "journals": journals, "temporaries": temporaries
        })
    );
}
