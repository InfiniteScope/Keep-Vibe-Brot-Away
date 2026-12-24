//! Synthetic rollouts and a controllable store. Never use the user's sessions.
use super::*;
use crate::events::StoreUnavailable;

#[test]
fn visibility_changes_keep_the_pending_warning_until_the_connection_changes() {
    let mut core = Core::empty(Settings { codex_project: Some("here".into()), ..Default::default() });
    core.codex_pending = 2;
    let mut settings = core.settings.clone();
    settings.codex_all_sessions = true;
    apply_settings(&mut core, settings.clone());
    assert_eq!(core.codex_pending, 2);
    assert_eq!(core.codex.phase, Phase::Unavailable);
    settings.codex_project = None;
    apply_settings(&mut core, settings);
    assert_eq!(core.codex_pending, 0);
    assert_eq!(core.codex, Activity::default());
}

#[test]
fn storage_backpressure_retries_the_exact_suffix_before_polling_again() {
    let mut f = Fixture::new();
    let turns = header(&f.repo) + &start(&f.repo, FIRST, 1) + &finish(FIRST, 2_000) + &start(&f.repo, SECOND, 3_000);
    append(&f.file, &turns);
    let mut accepted = Vec::new();
    let mut original = Vec::new();
    f.watcher.dispatch(&f.home, NOW + 3_010, |batch| {
        original.clone_from(&batch.events);
        assert_eq!(kinds(&original), ["turn.started", "turn.ended", "turn.started"]);
        uncommitted(batch.events, |event| {
            if !accepted.is_empty() {
                return Err(anyhow::Error::new(StoreUnavailable).context("temporary busy"));
            }
            accepted.push(event);
            Ok(None)
        })
    });
    assert_eq!(accepted, original[..1]);
    assert_eq!(f.watcher.pending, original[1..]);

    append(&f.file, &finish(SECOND, 4_000));
    for attempt in 0..10 {
        let mut calls = 0;
        f.watcher.dispatch(&f.home, NOW + 4_010 + attempt, |batch| {
            assert!(!batch.complete);
            assert_eq!(batch.waiting, 2);
            assert_eq!(batch.activity.phase, Phase::Unavailable);
            assert_eq!(batch.events, original[1..]);
            uncommitted(batch.events, |event| {
                calls += 1;
                assert_eq!(event, original[1]);
                Err(StoreUnavailable.into())
            })
        });
        assert_eq!(calls, 1);
        assert_eq!(f.watcher.pending, original[1..]);
    }

    for ms in [5_000, 6_000, 7_000] {
        f.watcher.dispatch(&f.home, NOW + ms, |batch| {
            uncommitted(batch.events, |event| {
                accepted.push(event);
                Ok(None)
            })
        });
        assert!(f.watcher.pending.is_empty());
    }
    assert_eq!(accepted[..3], original);
    assert_eq!(kinds(&accepted), ["turn.started", "turn.ended", "turn.started", "turn.ended"]);
    let events = VecDeque::from(accepted);
    for i in [1, 3] {
        let turn = workunit::aggregate_at_boundary(&events, &events[i].id).unwrap();
        assert_eq!(turn.source_events, [events[i - 1].clone(), events[i].clone()]);
    }
}

#[test]
fn a_visibility_change_and_a_temporarily_missing_repo_keep_only_linked_events() {
    let mut f = Fixture::new();
    f.watcher.set_visibility(true, true);
    append(&f.file, &(header(&f.repo) + &start(&f.repo, FIRST, 1) + &finish(FIRST, 10)));
    let outside = f.file.with_file_name("rollout-other.jsonl");
    let foreign = (header("other") + &start("other", SECOND, 1)).replace(SESSION, "bbbbbbbb-2222-4333-8444-555555555555");
    append(&outside, &foreign);
    f.watcher.dispatch(&f.home, NOW + 20, |batch| {
        assert_eq!(batch.activity.sessions.len(), 2);
        uncommitted(batch.events, |_| Err(StoreUnavailable.into()))
    });
    let pending = f.watcher.pending.clone();
    assert_eq!(kinds(&pending), ["turn.started", "turn.ended"]);
    assert!(pending.iter().all(|e| e.project_path == f.repo));
    f.watcher.set_visibility(false, false);
    let root = Path::new(&f.repo);
    fs::rename(root.join(".git"), root.join("offline")).unwrap();
    f.watcher.dispatch(&f.home, NOW + 30, |batch| {
        assert!(!batch.complete && batch.events.is_empty());
        assert_eq!(batch.activity.phase, Phase::Unavailable);
        Vec::new()
    });
    assert_eq!(f.watcher.pending, pending);
    fs::rename(root.join("offline"), root.join(".git")).unwrap();
    // Even past the adapter's freshness window, the already observed
    // metadata must be delivered without rediscovering the rollout.
    f.watcher.dispatch(&f.home, NOW + 300_000, |batch| {
        assert!(!batch.show_all && !batch.show_names);
        assert!(batch.activity.sessions.is_empty() && batch.activity.recent.is_empty());
        assert_eq!(batch.events, pending);
        Vec::new()
    });
    assert!(f.watcher.pending.is_empty());
}

#[test]
fn disconnect_and_reconnect_to_the_same_path_revokes_pending_and_inflight_events() {
    let mut f = Fixture::new();
    append(&f.file, &(header(&f.repo) + &start(&f.repo, FIRST, 1) + &finish(FIRST, 10)));
    let settings = Settings { codex_project: Some(f.repo.clone()), ..Default::default() };
    let mut core = Core::empty(settings.clone());
    f.watcher.dispatch(&f.home, NOW + 20, |batch| {
        assert!(batch.current(&core));
        apply_settings(&mut core, Settings::default());
        apply_settings(&mut core, settings);
        core.connection.since_ms = NOW + 30;
        assert!(!batch.current(&core));
        uncommitted(batch.events, |_| Err(StoreUnavailable.into()))
    });
    assert_eq!(f.watcher.pending.len(), 2);
    append(&f.file, &(start(&f.repo, SECOND, 40) + &finish(SECOND, 50)));
    let old = f.watcher.pending.clone();
    let mut resumed = Observer::resume(Some(f.watcher), f.repo.clone(), core.connection, NOW + 60);
    assert!(resumed.pending.is_empty());
    resumed.dispatch(&f.home, NOW + 60, |batch| {
        assert!(batch.current(&core));
        assert_eq!(kinds(&batch.events), ["turn.started", "turn.ended"]);
        assert!(batch.events.iter().all(|event| !old.contains(event)));
        Vec::new()
    });
}

#[test]
fn duplicates_and_invalid_events_do_not_block_future_deliveries() {
    let mut f = Fixture::new();
    append(&f.file, &(header(&f.repo) + &start(&f.repo, FIRST, 1) + &finish(FIRST, 10) + &start(&f.repo, SECOND, 20)));
    let mut seen = 0;
    f.watcher.dispatch(&f.home, NOW + 30, |batch| {
        uncommitted(batch.events, |event| {
            seen += 1;
            match seen {
                1 => anyhow::bail!("invalid input"),
                2 => Ok(None),
                _ => Ok(Some(event)),
            }
        })
    });
    assert_eq!(seen, 3);
    assert!(f.watcher.pending.is_empty());
}
