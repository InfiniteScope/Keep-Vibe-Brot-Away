use super::*;

fn linked() -> Core {
    let mut core = Core::empty(Settings { codex_project: Some("project-A".into()), ..Default::default() });
    core.codex_pending = 2;
    core
}

fn change(target: Option<&str>) -> Action {
    Action::Project { project: target.map(str::to_owned), all: true, names: true }
}

fn prompt(core: &Core) -> Prompt {
    core.codex_leave.prompt.clone().unwrap().0
}

#[test]
fn native_quit_never_blocks_the_ui_or_races_a_poll() {
    let poll = tokio::sync::Mutex::new(());
    let core = Mutex::new(linked());
    assert!(!native_exit_ready(&poll, &core));
    {
        let mut locked = core.lock();
        locked.codex_pending = 0;
        assert!(!native_exit_ready(&poll, &core));
        assert!(!locked.codex_leave.exiting);
    }
    {
        let _write = poll.try_lock().unwrap();
        assert!(!native_exit_ready(&poll, &core));
        core.lock().codex_pending = 1;
    }
    assert!(!native_exit_ready(&poll, &core));
    assert!(!allow_exit(&mut core.lock()));
    assert_eq!(prompt(&core.lock()).count, 1);
    core.lock().codex_pending = 0;
    assert!(core.lock().codex_leave.finish_batch(0));
    assert!(native_exit_ready(&poll, &core));
    assert!(core.lock().codex_leave.exiting);
    assert!(native_exit_ready(&poll, &core));
}

#[test]
fn exit_from_either_menu_or_the_os_is_guarded_until_the_batch_is_saved() {
    let mut core = linked();
    assert!(!allow_exit(&mut core));
    let first = prompt(&core);
    assert_eq!(first.action, "exit");
    assert_eq!(first.count, 2);
    assert!(!serde_json::to_string(&first).unwrap().contains("project-A"));
    assert!(!allow_exit(&mut core));
    assert_eq!(prompt(&core).id, first.id);
    assert!(!core.codex_leave.finish_batch(2));
    core.codex_leave.prompt = None; // User closed settings.
    assert!(core.codex_leave.choice(&first.id, 2).is_none());
    assert!(!core.codex_leave.exiting);
    assert_eq!(core.codex_pending, 2);
    assert!(!allow_exit(&mut core));
    assert_ne!(prompt(&core).id, first.id);
    core.codex_pending = 0;
    assert!(core.codex_leave.finish_batch(0));
    assert!(!core.codex_leave.exiting);
    assert!(allow_exit(&mut core));
    assert!(core.codex_leave.prompt.is_none());
    let batch = Batch { project: "project-A", connection: core.connection, ..Default::default() };
    assert!(!batch.current(&core));
}

#[test]
fn stale_consent_cannot_discard_a_partial_retry_or_an_equal_sized_new_batch() {
    let mut core = linked();
    assert!(!allow_exit(&mut core));
    let original = prompt(&core);
    core.codex_pending = 1;
    assert!(core.codex_leave.finish_batch(1));
    let tail = prompt(&core);
    assert_eq!(tail.count, 1);
    assert_ne!(original.id, tail.id);
    assert!(core.codex_leave.choice(&original.id, 1).is_none());
    core.codex_pending = 0;
    assert!(core.codex_leave.finish_batch(0));
    core.codex_pending = 2;
    assert!(!allow_exit(&mut core));
    assert!(core.codex_leave.choice(&original.id, 2).is_none());
    assert!(core.codex_leave.choice(&tail.id, 2).is_none());
    let current = prompt(&core);
    let action = core.codex_leave.choice(&current.id, 2).unwrap();
    commit(&mut core, action, |_| panic!("exit must not rewrite settings")).unwrap();
    assert!(allow_exit(&mut core));
    assert!(core.codex_leave.choice(&current.id, 2).is_none());
    assert_eq!(core.settings.codex_project.as_deref(), Some("project-A"));
}

#[tokio::test]
async fn keep_saving_during_a_retry_preserves_the_grant_and_signals_the_one_writer() {
    let mut core = linked();
    assert!(!allow_exit(&mut core));
    let request = prompt(&core);
    assert!(core.codex_leave.resolve(&request.id, 2, false).is_none());
    assert!(core.codex_leave.prompt.is_none());
    assert!(!core.codex_leave.exiting);
    assert_eq!(core.codex_pending, 2);
    assert_eq!(core.settings.codex_project.as_deref(), Some("project-A"));
    tokio::time::timeout(Duration::from_secs(1), core.codex_leave.retry.notified()).await.unwrap();
    assert!(!core.codex_leave.finish_batch(1));
    assert!(core.codex_leave.resolve(&request.id, 1, true).is_none());
}

#[tokio::test]
async fn exit_and_discard_wait_for_the_poll_to_publish_the_actual_suffix() {
    let core = Mutex::new(linked());
    core.lock().codex_pending = 0;
    let poll = tokio::sync::Mutex::new(());
    let producer = poll.lock().await;
    let exit = after_poll(&poll, &core, allow_exit);
    tokio::pin!(exit);
    // A fresh poll has advanced its cursor but not delivered either event.
    assert!(futures_util::poll!(&mut exit).is_pending());
    core.lock().codex_pending = 2;
    drop(producer);
    assert!(!exit.await);
    let original = prompt(&core.lock());

    let retry = poll.lock().await;
    let discard = after_poll(&poll, &core, |c| c.codex_leave.resolve(&original.id, c.codex_pending, true));
    tokio::pin!(discard);
    assert!(futures_util::poll!(&mut discard).is_pending());
    {
        let mut c = core.lock();
        c.codex_pending = 1;
        assert!(c.codex_leave.finish_batch(1));
    }
    drop(retry);
    assert!(discard.await.is_none());
    assert_eq!(prompt(&core.lock()).count, 1);
    assert!(!core.lock().codex_leave.exiting);
}

#[test]
fn switch_and_disconnect_retain_the_grant_on_write_failure_and_never_hijack_a_prompt() {
    for target in [None, Some("project-B")] {
        let mut core = linked();
        let grant = core.connection;
        assert!(core.codex_leave.request(2, change(target)));
        let request = prompt(&core);
        assert_eq!(request.action, if target.is_some() { "switch" } else { "disconnect" });
        assert!(!allow_exit(&mut core));
        assert_eq!(prompt(&core).id, request.id);
        let action = core.codex_leave.choice(&request.id, 2).unwrap();
        assert!(commit(&mut core, action, |_| Err("busy")).is_err());
        assert_eq!(core.connection, grant);
        assert_eq!(core.settings.codex_project.as_deref(), Some("project-A"));
        assert_eq!(core.codex_pending, 2);
        assert!(!core.codex_leave.exiting);
        // A visibility edit is safe. The prompt cannot roll back unrelated edits.
        commit(&mut core, change(Some("project-A")), |_| Ok(())).unwrap();
        assert_eq!(core.connection, grant);
        assert_eq!(core.codex_pending, 2);
        core.settings.paused = true;
        let action = core.codex_leave.choice(&request.id, 2).unwrap();
        commit(&mut core, action, |_| Ok(())).unwrap();
        assert_eq!(core.settings.codex_project.as_deref(), target);
        assert_eq!(core.settings.codex_show_names, target.is_some());
        assert!(core.settings.paused);
        assert_ne!(core.connection, grant);
        assert_eq!(core.codex_pending, 0);
        assert!(core.codex_leave.choice(&request.id, 2).is_none());
        assert!(!core.codex_leave.exiting);
    }
}
