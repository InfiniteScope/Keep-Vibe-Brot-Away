//! Auxiliary writers share the profile lock. The prompt file may belong
//! to a checkout shared by multiple profiles, so it has its own OS lock.
use super::*;
use crate::{crypto::Keyring, settings};

pub(super) fn standalone(result: anyhow::Result<()>) -> String {
    match result {
        Ok(()) => "written".into(),
        Err(e) if e.downcast_ref::<io::Error>().is_some_and(|e| e.kind() == io::ErrorKind::WouldBlock) => "busy".into(),
        Err(e) => panic!("{e}"),
    }
}

fn settings_and_providers(phase: &str) {
    let mut lab = Lab::new();
    let dir = lab.profile();
    let config = Settings { daily_budget: 77, ..Default::default() };
    settings::save_settings(&dir, &config).unwrap();
    let keys = Keyring::new(&dir);
    keys.set("unrelated", "preserved-fixture").unwrap();
    keys.set("fixture", "old-synthetic-value").unwrap();

    let before = phase == "synced";
    lab.interrupt(Action::Configure, "settings.json", phase);
    assert_eq!(lab.one(Action::Restart, None).finish(), "0:0:0");
    assert_eq!(settings::load_settings(&dir).unwrap().daily_budget, if before { 77 } else { 137 });
    assert_eq!(lab.one(Action::Configure, None).finish(), "written");
    lab.interrupt(Action::Provider, "secrets.enc", phase);
    assert_eq!(lab.one(Action::Restart, None).finish(), "0:0:0");
    assert_eq!(keys.get("fixture").unwrap(), if before { "old-synthetic-value" } else { "new-synthetic-value" });
    assert_eq!(keys.get("unrelated").unwrap(), "preserved-fixture");
    assert_eq!(lab.one(Action::Provider, None).finish(), "written");
    assert_eq!(keys.get("fixture").unwrap(), "new-synthetic-value");
    assert_eq!(keys.get("unrelated").unwrap(), "preserved-fixture");
    assert_eq!(settings::load_settings(&dir).unwrap().daily_budget, 137);
    assert_clean(&dir);
}

fn budget(phase: &str) {
    let mut lab = Lab::new();
    let dir = lab.profile();
    settings::save_settings(&dir, &Settings { daily_budget: 1, ..Default::default() }).unwrap();
    lab.interrupt(Action::Budget(1), "budget.json", phase);
    assert_eq!(lab.one(Action::Restart, None).finish(), "0:0:0");
    let spent = u64::from(phase == "replaced");
    assert_eq!(load_persisted(&dir).unwrap().0.budget.used, spent);
    assert_eq!(lab.one(Action::Budget(1), None).finish(), (1 - spent).to_string());
    let after = load_persisted(&dir).unwrap().0.budget;
    assert_eq!((after.used, after.rejected), (1, spent));
    assert_clean(&dir);
}

fn assert_prompt_block(bytes: &[u8], prior: &[u8], id: usize, partial: bool) {
    let block = bytes.strip_prefix(prior).expect("existing prompt bytes changed");
    let header = block.strip_prefix(b"\n## ").unwrap().split(|b| *b == b'\n').next().unwrap();
    let stamp = std::str::from_utf8(header).unwrap();
    assert_eq!(stamp.len(), 19);
    chrono::NaiveDateTime::parse_from_str(stamp, "%Y-%m-%d %H:%M:%S").unwrap();
    let expected = format!("\n## {stamp}\n{}\n", prompt(id));
    if partial {
        assert!(block.len().abs_diff(expected.len() / 2) <= 4, "expected half of the new block");
        assert!(expected.as_bytes().starts_with(block));
        // A valid prefix ending inside a UTF-8 character has no complete error length.
        assert_eq!(std::str::from_utf8(block).unwrap_err().error_len(), None);
    } else {
        assert!(block == expected.as_bytes(), "incomplete or extra prompt bytes");
    }
}

fn staged_prompt(parent: &Path, linked: bool) -> Vec<u8> {
    use cap_fs_ext::MetadataExt;
    let entries = fs::read_dir(parent)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|s| !matches!(s.as_str(), ".next-prompt.lock" | "next-prompt.md"))
        .collect_vec();
    assert_eq!(entries.len(), 1, "{entries:?}");
    let name = &entries[0];
    let id = name.strip_prefix(".next-prompt.").unwrap().strip_suffix(".tmp").unwrap();
    assert!(id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
    let dir = project::open(parent).unwrap();
    let staged = project::file(&dir, name).unwrap().metadata().unwrap();
    if linked {
        let published = project::file(&dir, "next-prompt.md").unwrap().metadata().unwrap();
        assert_eq!((staged.nlink(), published.nlink()), (2, 2));
        assert_eq!((staged.dev(), staged.ino()), (published.dev(), published.ino()));
    } else {
        assert_eq!(staged.nlink(), 1);
    }
    fs::read(parent.join(name)).unwrap()
}

fn prompt_lock(phase: &str, existing: bool) {
    let mut lab = Lab::new();
    let path = lab.profile().join(".kvba/next-prompt.md");
    fs::create_dir(path.parent().unwrap()).unwrap();
    let prior = "旧稿\r\n未换行".as_bytes();
    if existing {
        fs::write(&path, prior).unwrap();
    }
    let mut interrupted = lab.one(Action::Prompt, Some(("next-prompt.md", phase)));
    let first = interrupted.id;
    let contested = existing && matches!(phase, "partial" | "staged");
    let waiter = contested.then(|| {
        assert!(interrupted.wait(Some(PAUSED)), "writer did not reach {phase}");
        // Only a real WouldBlock can pause the second writer here. Keep it
        // behind the pipe barrier until we inspect the crash residue.
        let mut worker = lab.one(Action::Prompt, Some(("next-prompt.md", "contended")));
        assert!(worker.wait(Some(PAUSED)), "second writer did not contend at {phase}");
        worker
    });
    interrupted.kill_paused();
    // The generic profile reader rejects aliases. Here both hard links
    // are intentional and their identity is verified by staged_prompt.
    let published = if phase == "linked" { Some(fs::read(&path).unwrap()) } else { store::read_bytes(&path).unwrap() };
    let prefix = if existing { prior } else { b"" };
    if matches!(phase, "flushed" | "linked") {
        assert_prompt_block(published.as_deref().unwrap(), prefix, first, false);
    } else {
        let expected = existing.then_some(prior);
        assert!(
            published.as_deref() == expected,
            "unexpected publication at {phase}: expected {:?} bytes, found {:?}",
            expected.map(<[u8]>::len),
            published.as_ref().map(Vec::len)
        );
    }
    if matches!(phase, "partial" | "staged" | "linked") {
        let staged = staged_prompt(path.parent().unwrap(), phase == "linked");
        assert_prompt_block(&staged, prefix, first, phase == "partial");
        if phase == "linked" {
            assert!(published.as_deref() == Some(staged.as_slice()));
        }
    }

    let next = if let Some(mut worker) = waiter {
        worker.release();
        worker
    } else {
        lab.one(Action::Prompt, None)
    };
    let second = next.id;
    assert_eq!(next.finish(), "appended");
    assert_prompt_block(&fs::read(&path).unwrap(), published.as_deref().unwrap_or_default(), second, false);
    let mut entries = fs::read_dir(path.parent().unwrap()).unwrap().map(|e| e.unwrap().file_name()).collect_vec();
    entries.sort();
    assert_eq!(entries, [".next-prompt.lock", "next-prompt.md"]);
    COUNTS.with_borrow_mut(|counts| {
        counts.prompt_retries += 1;
        counts.prompt_waiters += usize::from(contested);
    });
    if contested {
        println!("prompt contended phase={phase} owner=killed waiter=appended_once");
    }
}

fn deferred_item() -> BatchItem {
    let pass = GatePass { branch: gate::Branch::Review, score: 80, p0: false, theme_hint: "account".into(), reason: String::new() };
    BatchItem { pass, project_path: PROJECT.into(), ref_event_id: "delayed".into(), created_at: now_ts() - 3 * 3600 }
}

#[cfg(windows)]
fn interrupted_immediate() {
    let mut lab = Lab::new();
    let dir = lab.profile();
    let queue = dir.join("queue.json");
    let calls = dir.join("model-calls");
    Keyring::new(&dir).set("openai", "mock-only").unwrap();
    settings::save_settings(&dir, &Settings { daily_budget: 1, ..Default::default() }).unwrap();
    write_json(&queue, &[incoming(ID), incoming("two")]).unwrap();
    lab.interrupt(Action::Immediate, "batch.json", "replaced");
    let (core, _) = load_persisted(&dir).unwrap();
    assert_eq!(core.pending().map(|c| c.id.as_str()).collect_vec(), [ID, "two", "competing"]);
    assert_eq!((core.budget.used, core.budget.rejected), (1, 0));
    assert_eq!((core.stats.cards_evidence, core.stats.cards_llm), (1, 0));
    assert_eq!(core.pending_batch.len(), 1);
    let item = &core.pending_batch[0];
    let id = item.delivery_id();
    let draft = core.batch.prepared(item).unwrap();
    assert!(draft.from_llm);
    assert_eq!(draft.text, "prepared response");
    assert_eq!(item.ref_event_id, "immediate");
    assert_eq!(fs::read(&calls).unwrap(), b"x");

    // Simulate a minute offline to isolate capacity from the rate limit.
    let mut cards = read_json::<Vec<Card>>(&queue).unwrap();
    for card in &mut cards {
        card.created_at -= 60;
    }
    write_json(&queue, &cards).unwrap();
    assert_eq!(lab.one(Action::Deferred, None).finish(), "waiting");
    assert_eq!(lab.one(Action::Answer, None).finish(), "answered");
    assert_eq!(lab.one(Action::Deferred, None).finish(), "delivered");
    for _ in 0..2 {
        assert_eq!(lab.one(Action::Deferred, None).finish(), "empty");
        let (restored, _) = load_persisted(&dir).unwrap();
        assert_eq!((restored.budget.used, restored.budget.rejected), (1, 0));
        assert_eq!((restored.stats.cards_created, restored.stats.cards_llm, restored.stats.cards_evidence), (2, 1, 1));
        assert_eq!(restored.history.len(), 1);
        assert_eq!(restored.history[0].id, ID);
        assert_eq!(restored.pending().map(|c| c.id.as_str()).collect_vec(), ["two", "competing", id.as_str()]);
        let delivered = restored.queue.back().unwrap();
        assert_eq!(delivered.ref_event_id, "immediate");
        assert_eq!(delivered.text, draft.text);
        assert_eq!(fs::read(&calls).unwrap(), b"x");
        assert!(restored.pending_batch.is_empty());
    }
    assert_clean(&dir);
    println!("immediate full_during_request=1 killed_after_draft=1 provider_calls=1 budget_used=1 delivered=1");
}

fn unreadable_batch(lab: &mut Lab) {
    let dir = lab.profile();
    let path = dir.join("batch.json");
    let original = dir.join("saved-batch.json");
    fs::rename(&path, &original).unwrap();
    let files = ["saved-batch.json", "queue.json", "history.json", "budget.json", "stats.json", "cooldown.json"];
    let snapshot = || files.map(|name| fs::read(dir.join(name)).unwrap());
    let before = snapshot();
    fs::create_dir(&path).unwrap();
    for _ in 0..2 {
        assert_eq!(lab.one(Action::BatchBlocked, None).finish(), "preserved");
        assert_eq!(snapshot(), before);
        assert!(path.is_dir());
    }
    fs::remove_dir(&path).unwrap();
    fs::write(&path, b"[{").unwrap();
    for _ in 0..2 {
        assert_eq!(lab.one(Action::BatchBlocked, None).finish(), "preserved");
        assert_eq!(snapshot(), before);
        assert_eq!(fs::read(&path).unwrap(), b"[{");
    }
    fs::remove_file(&path).unwrap();
    fs::rename(original, path).unwrap();
}

// The provider is a deterministic local fixture. Charge a real slot only
// if the worker cannot reuse an already-persisted result.
#[cfg(not(windows))]
pub(super) fn deliver(dir: &Path, core: &mut Core) -> String {
    let Some(item) = core.pending_batch.pop_front() else { return "empty".into() };
    core.batch.active = Some(item.clone());
    if core.batch.prepared(&item).is_none() {
        assert!(llm::budget::test_charge(core, dir));
        let draft = AnalysisOut { text: "prepared response".into(), from_llm: true, ..Default::default() };
        core.batch.stage(&item, &draft);
        save_batch(dir, core).unwrap();
    }
    let mut card = incoming(&item.delivery_id());
    card.text = core.batch.prepared(&item).unwrap().text;
    queue::test_insert(core, dir, card).unwrap();
    checkpoint(&dir.join("batch.json"), "delivered");
    core.batch.active = None;
    save_batch(dir, core).unwrap();
    "delivered".into()
}

fn interrupted_deferred() {
    // Fail repeatedly after the last available model slot has been used.
    let mut lab = Lab::new();
    let dir = lab.profile();
    let item = deferred_item();
    #[cfg(windows)]
    Keyring::new(&dir).set("openai", "mock-only").unwrap();
    settings::save_settings(&dir, &Settings { daily_budget: 1, ..Default::default() }).unwrap();
    write_json(dir.join("batch.json"), &[&item]).unwrap();
    lab.interrupt(Action::Deferred, "batch.json", "replaced");
    lab.interrupt(Action::Deferred, "queue.json", "synced");
    lab.interrupt(Action::Deferred, "queue.json", "replaced");
    for phase in ["synced", "replaced"] {
        lab.interrupt(Action::Restart, "batch.json", phase);
    }
    assert_eq!(lab.one(Action::Deferred, None).finish(), "empty");
    let (core, _) = load_persisted(&dir).unwrap();
    assert_eq!((core.budget.used, core.budget.rejected, core.stats.cards_created), (1, 0, 1));
    assert_eq!(core.queue.len(), 1);
    assert_eq!(core.queue[0].id, item.delivery_id());
    assert_eq!(core.queue[0].text, "prepared response");
    #[cfg(windows)]
    {
        assert_eq!((core.stats.cards_llm, core.stats.cards_evidence, core.stats.cards_template), (1, 0, 0));
        assert_eq!(fs::read(dir.join("model-calls")).unwrap(), b"x");
    }
    assert_clean(&dir);

    // The pending TTL is shorter than the batch TTL. Model three hours
    // offline by aging the committed card only after its journal settled.
    let mut lab = Lab::new();
    let dir = lab.profile();
    #[cfg(windows)]
    Keyring::new(&dir).set("openai", "mock-only").unwrap();
    write_json(dir.join("batch.json"), &[&item]).unwrap();
    lab.interrupt(Action::Deferred, "batch.json", "delivered");
    let path = dir.join("queue.json");
    let mut cards = read_json::<Vec<Card>>(&path).unwrap();
    cards[0].created_at = item.created_at;
    write_json(&path, &cards).unwrap();
    unreadable_batch(&mut lab);
    lab.interrupt(Action::Restart, "batch.json", "synced");
    assert_eq!(lab.one(Action::Restart, None).finish(), "0:0:0");
    let (mut core, _) = load_persisted(&dir).unwrap();
    queue::persist_queue(&mut core, &dir).unwrap();
    assert_eq!(lab.one(Action::Deferred, None).finish(), "empty");
    let (core, _) = load_persisted(&dir).unwrap();
    assert_eq!((core.budget.used, core.budget.rejected, core.stats.cards_created), (1, 0, 1));
    assert!(core.queue.is_empty() && core.history.is_empty() && core.pending_batch.is_empty());
    assert_eq!(fs::read(dir.join("batch.json")).unwrap(), b"[]");
    #[cfg(windows)]
    assert_eq!(fs::read(dir.join("model-calls")).unwrap(), b"x");
    assert_clean(&dir);
    println!("expired_delivery unreadable_starts=2 damaged_starts=2 interrupted_retirement=1 redeliveries=0");
}

#[cfg(windows)]
fn interruption_before_draft_publication() {
    // A charge may already be durable when no response can be recovered.
    // Do not invent a card or refund and send a second request at the cap.
    for (file, phase, calls) in [("budget.json", "replaced", 0), ("batch.json", "synced", 1)] {
        let mut lab = Lab::new();
        let dir = lab.profile();
        let item = deferred_item();
        Keyring::new(&dir).set("openai", "mock-only").unwrap();
        settings::save_settings(&dir, &Settings { daily_budget: 1, ..Default::default() }).unwrap();
        write_json(dir.join("batch.json"), &[&item]).unwrap();
        lab.interrupt(Action::Deferred, file, phase);
        for _ in 0..2 {
            assert_eq!(lab.one(Action::Deferred, None).finish(), "waiting");
        }
        let (core, _) = load_persisted(&dir).unwrap();
        assert_eq!((core.budget.used, core.budget.rejected), (1, 0));
        assert_eq!(core.pending_batch.len(), 1);
        assert_eq!(core.pending_batch[0].delivery_id(), item.delivery_id());
        assert!(!core.batch.has_draft(&item));
        assert!(core.queue.is_empty() && core.history.is_empty());
        let count = fs::read(dir.join("model-calls")).unwrap_or_default();
        assert_eq!(count, vec![b'x'; calls]);
        assert_clean(&dir);
    }
    println!("paid_without_draft at_cap=waiting retries=0 phantom_cards=0");
}

pub(super) fn interrupt_writes() {
    for phase in ["synced", "replaced"] {
        settings_and_providers(phase);
        budget(phase);
    }
    for phase in ["partial", "locked", "staged", "flushed"] {
        for existing in [true, false] {
            prompt_lock(phase, existing);
        }
    }
    prompt_lock("linked", false);
    interrupted_deferred();
    #[cfg(windows)]
    {
        interrupted_immediate();
        interruption_before_draft_publication();
    }
    println!("auxiliary config=preserved unrelated_provider=preserved budget=bounded prompt_lock=released deferred_charges=1");
}
