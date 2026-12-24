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

fn prompt_lock(phase: &str) {
    let mut lab = Lab::new();
    let path = lab.profile().join(".kvba/next-prompt.md");
    fs::create_dir(path.parent().unwrap()).unwrap();
    fs::write(&path, b"prior\n").unwrap();
    let interrupted = lab.one(Action::Prompt, Some(("next-prompt.md", phase)));
    let first = interrupted.id;
    interrupted.kill_paused();
    let next = lab.one(Action::Prompt, None);
    let second = next.id;
    assert_eq!(next.finish(), "appended");
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.starts_with("prior\n"));
    assert_eq!(text.matches(&prompt(first)).count(), usize::from(phase == "flushed"));
    assert_eq!(text.matches(&prompt(second)).count(), 1);
    assert_clean(path.parent().unwrap());
}

fn deferred_item() -> BatchItem {
    let pass = GatePass { branch: gate::Branch::Review, score: 80, p0: false, theme_hint: "account".into(), reason: String::new() };
    BatchItem { pass, project_path: PROJECT.into(), ref_event_id: "delayed".into(), created_at: now_ts() - 3 * 3600 }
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
    lab.interrupt(Action::Restart, "batch.json", "synced");
    assert_eq!(lab.one(Action::Restart, None).finish(), "0:0:0");
    let (mut core, _) = load_persisted(&dir).unwrap();
    queue::persist_queue(&mut core, &dir).unwrap();
    assert_eq!(lab.one(Action::Deferred, None).finish(), "empty");
    assert_eq!(load_persisted(&dir).unwrap().0.budget.used, 1);
    #[cfg(windows)]
    assert_eq!(fs::read(dir.join("model-calls")).unwrap(), b"x");
    assert_clean(&dir);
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
    for phase in ["locked", "flushed"] {
        prompt_lock(phase);
    }
    interrupted_deferred();
    #[cfg(windows)]
    interruption_before_draft_publication();
    println!("auxiliary config=preserved unrelated_provider=preserved budget=bounded prompt_lock=released deferred_charges=1");
}
