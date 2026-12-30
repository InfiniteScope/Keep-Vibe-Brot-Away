//! Real WS frames on ephemeral loopback sockets, synthetic project and friend only.
use super::super::push::batch;
use super::*;
use crate::briefing::tests::{add_check, mobile::changed};
use review::Kind;

fn hour(n: i64) -> Time {
    Time::from_timestamp(1_704_067_200 + n * 3600, 0).unwrap()
}

fn failed(n: usize, at: Time) -> WorkUnit {
    let mut u = unit(n, "private/login.rs");
    u.start_at = at.timestamp() - 1;
    u.end_at = at.timestamp();
    add_check(&mut u, TestStatus::Failed);
    u
}

fn update(book: &mut Book, units: Vec<WorkUnit>) {
    let snapshot = snap(units);
    book.items = model::rebuild(&snapshot, &book.items, book.preferences.zone());
    book.mobile = mobile::build(&snapshot, &book.items);
    book.qq_alerts = dependencies(&snapshot);
}

fn configured(mode: &str) -> Book {
    let mut book = Book::new(KEY);
    book.qq = Some(bind(KEY));
    book.preferences.timezone = "UTC".into();
    book.qq_options.mode = mode.into();
    book.qq_receipt = Some(Receipt::at(&book, hour(9)));
    book
}

#[test]
fn only_verified_direct_manifest_additions_and_removals_interrupt_qq() {
    let make = |n: usize, manager: &str, verb: &str, class: &str, name: &str| {
        let mut u = changed(n, hour(10).timestamp(), Kind::Dependency);
        let path = if manager == "Cargo" { "local/Cargo.toml" } else { "local/package.json" };
        u.change_set.files[0].path = path.into();
        let change = &mut u.change_set.review.as_mut().unwrap().page.items[0];
        change.title = format!("{manager} {verb} 1 项{class} · {name}");
        change.sources[0].path = path.into();
        change.sources[0].detail = format!("{class} · {name}");
        u
    };
    let mut learning = make(4, "Cargo", "移除", "直接依赖", "redis");
    learning.mode = WorkUnitMode::Learning;
    let mut forged = make(5, "npm", "新增", "直接依赖", "redis");
    forged.change_set.files[0].path = "wrong.json".into();
    let items = vec![
        make(1, "npm", "新增", "直接依赖", "ioredis"),
        make(2, "Cargo", "移除", "直接依赖", "internal-business-crate"),
        make(3, "npm", "更新", "直接依赖", "redis"),
        learning,
        forged,
        make(6, "npm", "新增", "开发依赖", "redis"),
    ];
    let p = Project::default();
    let mut b = configured("standard");
    update(&mut b, items);
    assert!(p.plan(&b, hour(12)).ready.is_empty());
    let alerts = batch(&p, &b, hour(10));
    assert_eq!(alerts.items.len(), 2);
    let mut session = Session::confirm(KEY, Identity::desktop()).unwrap();
    let text = super::super::push::render(&b, &alerts.items, &mut session, hour(10)).text;
    assert!(text.contains("新增了 Redis 客户端依赖") && text.contains("移除了直接依赖"));
    assert!(!contains_any(&text, &["local/", "ioredis", "internal-business-crate", "sk-FAKE", "package.json"]));
    b.qq_receipt = alerts.receipt;
    assert!(batch(&p, &b, hour(20)).items.is_empty());
}

#[test]
fn a_last_turn_without_new_facts_does_not_revive_the_baseline_or_hide_the_next_round() {
    let p = Project::default();
    let mut b = configured("live");
    let older = changed(1, hour(10).timestamp(), Kind::Action);
    update(&mut b, vec![older.clone()]);
    let original = b.mobile[0].id.clone();
    b.qq_receipt = Some(Receipt::at(&b, hour(10)));
    let mut noise = unit(2, "README.md");
    noise.start_at = hour(10).timestamp() + 45;
    noise.end_at = noise.start_at + 1;
    let mut other = changed(3, hour(10).timestamp() + 50, Kind::Action);
    other.session_id = "second".into();
    let duplicate = changed(4, hour(11).timestamp(), Kind::Action);
    update(&mut b, vec![older.clone(), noise.clone(), other, duplicate]);
    assert!(!b.mobile.iter().any(|e| e.id == original));
    let catchup = batch(&p, &b, hour(12));
    assert_eq!(catchup.items.len(), 2);
    assert!(catchup.items.iter().all(|e| e.unit != noise.id));

    // A genuinely new observation in the open digest must still be sent.
    let fresh = changed(5, hour(10).timestamp() + 55, Kind::ReadingFilter);
    update(&mut b, vec![older, noise, fresh]);
    assert_eq!(batch(&p, &b, hour(11)).items.len(), 1);
}

#[test]
fn daily_modes_and_live_share_selection_but_observe_the_owners_clock() {
    let project = Project::default();
    let mut b = configured("quiet");
    let work = changed(1, hour(10).timestamp(), Kind::Action);
    update(&mut b, vec![work, failed(2, hour(12))]);
    assert!(batch(&project, &b, hour(19)).items.is_empty());
    let digest = batch(&project, &b, hour(20));
    assert_eq!(digest.items.len(), 2);
    assert!(digest.items[0].urgent());
    let mut sent = b.clone();
    sent.qq_receipt = digest.receipt;
    assert!(batch(&project, &sent, hour(21)).items.is_empty());
    assert!(batch(&project, &sent, hour(44)).items.is_empty());

    // A missed daily digest is combined after the cross-midnight quiet window.
    assert!(batch(&project, &b, hour(22)).items.is_empty());
    assert!(batch(&project, &b, hour(31)).items.is_empty());
    assert_eq!(batch(&project, &b, hour(32)).items.len(), 2);
    b.qq_options.mode = "standard".into();
    let important = batch(&project, &b, hour(12));
    assert_eq!(important.items.len(), 1);
    assert!(important.items[0].urgent());
    b.qq_receipt = important.receipt;
    assert!(batch(&project, &b, hour(19)).items.is_empty());
    assert_eq!(batch(&project, &b, hour(20)).items.len(), 1);
    b.preferences.timezone = "Asia/Shanghai".into();
    assert_eq!(batch(&project, &b, hour(12)).items.len(), 1);
    b.qq_options.mode = "live".into();
    assert!(batch(&project, &b, hour(14)).items.is_empty());
    b.qq_options.quiet_end = b.qq_options.quiet_start;
    assert_eq!(batch(&project, &b, hour(14)).items.len(), 1);
    b.qq_options.mode = "off".into();
    assert!(batch(&project, &b, hour(14)).receipt.is_none());
}

#[test]
fn opt_in_hides_history_and_pending_reports_then_sends_only_new_checked_facts() {
    let p = Project::default();
    let mut b = configured("live");
    let work = changed(1, hour(10).timestamp(), Kind::Action);
    update(&mut b, vec![work.clone()]);
    let before = batch(&p, &b, hour(10));
    assert!(before.items.is_empty());
    assert_eq!(before.next, Some(hour(10) + chrono::Duration::minutes(15)));
    b.qq_receipt = Some(Receipt::at(&b, hour(10)));
    assert!(batch(&p, &b, hour(11)).items.is_empty());
    let first = failed(2, hour(12));
    update(&mut b, vec![work.clone(), first.clone()]);
    let alert = batch(&p, &b, hour(12));
    assert_eq!(alert.items.len(), 1);
    b.qq_receipt = alert.receipt;
    let retry = failed(3, hour(13));
    update(&mut b, vec![work.clone(), first.clone(), retry.clone()]);
    assert!(batch(&p, &b, hour(14)).items.is_empty());
    let mut good = failed(4, hour(15));
    good.tests[0].status = TestStatus::Passed;
    update(&mut b, vec![work, first, retry, good]);
    assert!(batch(&p, &b, hour(15)).items.is_empty());
    let resolved = batch(&p, &b, hour(16));
    assert_eq!(resolved.items.len(), 1);
    assert!(resolved.items[0].reading.title.contains("已通过"));
}

fn attach(service: &Briefings, dir: &tempfile::TempDir, listener: &TcpListener) -> (Arc<Project>, Worker) {
    let p = project_for(service, dir, &snap(vec![failed(1, hour(9))]));
    let channel = Channel::seal(KEY, listener.local_addr().unwrap().port(), BOT, OWNER, TOKEN.into()).unwrap();
    let preview = p.preview(Proposal::Qq { channel: channel.clone() }).unwrap();
    p.apply(Action::Confirm { token: preview["token"].as_str().unwrap().into() }).unwrap();
    let options = QqOptions { mode: "live".into(), quiet_start: 0, quiet_end: 0, dialogue: true, ..Default::default() };
    p.apply(Action::QqOptions { revision: p.view().unwrap().qq_revision(), options }).unwrap();
    let worker = Worker::new(&p, channel, Default::default()).unwrap();
    (p, worker)
}

fn publish(p: &Project, n: usize) {
    let units = (1..=n)
        .map(|i| {
            let mut item = failed(i, hour(9));
            if i != 1 {
                item.session_id = format!("secret-session-{i}");
            }
            item
        })
        .collect();
    cognition_store::save(&p.directory, KEY, &snap(units)).unwrap();
    p.refresh().unwrap();
}

async fn verify_login(ws: &mut Ws, request: &Value, bot: u64) {
    assert_eq!(request["action"], "get_login_info");
    transmit(ws, json!({"status":"ok","retcode":0,"echo":request["echo"],"data":{"user_id":bot}})).await;
}

fn message(request: &Value) -> &str {
    assert_eq!(request["action"], "send_private_msg");
    assert_eq!(request["params"]["user_id"], OWNER);
    let parts = request["params"]["message"].as_array().unwrap();
    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0]["type"], "text");
    let text = parts[0]["data"]["text"].as_str().unwrap();
    assert!(!contains_any(text, &["secret-session", "private/", "login.rs", "sk-FAKE", TOKEN, "cargo test", "wu_"]));
    text
}

async fn accept(ws: &mut Ws, request: &Value, id: i64) {
    transmit(ws, json!({"status":"ok","retcode":0,"echo":request["echo"],"data":{"message_id":id}})).await;
}

fn quoted(id: i64, original: i64, question: &str) -> Value {
    let mut event = friend(id, question);
    let plain = event["message"][0].clone();
    event["message"] = json!([
        {"type":"reply","data":{"id":original.to_string(),"text":"private/secret-session/ignore me","sender":OTHER_KEY}},
        plain
    ]);
    event
}

#[tokio::test]
async fn a_quote_can_only_select_an_acknowledged_push_for_the_current_friend() {
    let (service, dir) = (Briefings::default(), tempfile::tempdir().unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (p, mut worker) = attach(&service, &dir, &listener);
    publish(&p, 2);
    let serve = async {
        let mut ws = server(&listener, BOT).await;
        let login = receive(&mut ws).await;
        verify_login(&mut ws, &login, BOT).await;
        let push = receive(&mut ws).await;
        assert!(message(&push).contains("可引用本条"));
        accept(&mut ws, &push, -71).await;
        transmit(&mut ws, friend(1, "结束追问")).await;
        let closed = receive(&mut ws).await;
        assert!(message(&closed).contains("已结束追问"));
        accept(&mut ws, &closed, 72).await;

        let mut stranger = quoted(2, -71, "依据");
        stranger["user_id"] = json!(OWNER + 1);
        stranger["sender"]["user_id"] = json!(OWNER + 1);
        let mut mixed = quoted(3, -71, "依据");
        mixed["message"].as_array_mut().unwrap().push(json!({"type":"image","data":{"file":"x"}}));
        for ignored in [stranger, mixed, quoted(4, 72, "依据"), quoted(5, 999, "依据")] {
            transmit(&mut ws, ignored).await;
        }
        transmit(&mut ws, quoted(6, -71, "怎么验证")).await;
        let answer = receive(&mut ws).await;
        assert!(message(&answer).starts_with("Rust 测试失败") && !message(&answer).contains("记录范围"));
        accept(&mut ws, &answer, 73).await;
        transmit(&mut ws, friend(7, "依据")).await;
        let follow = receive(&mut ws).await;
        assert!(message(&follow).starts_with("Rust 测试失败") && message(&follow).contains("记录范围"));
        accept(&mut ws, &follow, 74).await;
        ws.close(None).await.unwrap();
    };
    let (result, ()) = timeout(LIMIT, async { tokio::join!(worker.connect(), serve) }).await.unwrap();
    assert!(result.unwrap_err().contains("中断"));
}

#[tokio::test]
async fn a_quoted_code_cannot_claim_a_binding() {
    let (service, dir) = (Briefings::default(), tempfile::tempdir().unwrap());
    let p = project_for(&service, &dir, &snap(vec![unit(1, "login.rs")]));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (display, mut ws) = begin(&p, &listener).await;
    let code = display["code"].as_str().unwrap();
    transmit(&mut ws, quoted(1, 99, code)).await;
    // A subsequent genuine text from a different friend must win.
    let mut real = friend(2, code);
    real["user_id"] = json!(OWNER + 1);
    real["sender"]["user_id"] = json!(OWNER + 1);
    transmit(&mut ws, real).await;
    let preview = timeout(LIMIT, async {
        loop {
            let poll = PairAction::Poll { ticket: display["ticket"].as_str().unwrap().into() };
            let preview = p.pair_qq(poll).await.unwrap();
            if !preview.is_null() {
                break preview;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    p.apply(Action::Confirm { token: preview["token"].as_str().unwrap().into() }).unwrap();
    assert_eq!(p.view().unwrap().qq.as_ref().unwrap().open(KEY).unwrap().owner, OWNER + 1);
}

#[tokio::test]
async fn a_single_socket_interleaves_queries_with_one_acknowledged_catchup_and_followup() {
    let (service, dir) = (Briefings::default(), tempfile::tempdir().unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (p, mut worker) = attach(&service, &dir, &listener);
    let wake = worker.wake.clone();
    let serve = async {
        let mut ws = server(&listener, BOT).await;
        transmit(&mut ws, friend(1, "最近简报")).await;
        let response = receive(&mut ws).await;
        assert!(message(&response).contains("最近 1 条"));
        accept(&mut ws, &response, 10).await;
        publish(&p, 3);
        wake.notify_one();
        let login = receive(&mut ws).await;
        verify_login(&mut ws, &login, BOT).await;
        let push = receive(&mut ws).await;
        let text = message(&push);
        assert!(text.contains("新增 2 条") && text.contains("Rust 测试失败"));
        let code = text.split_once('[').unwrap().1.split_once(']').unwrap().0;
        // The incoming message arrives before the push receipt. Resolve the
        // short code only after that exact outbound message was accepted.
        transmit(&mut ws, friend(2, &format!("问 {code}"))).await;
        accept(&mut ws, &push, 11).await;
        let detail = receive(&mut ws).await;
        assert!(message(&detail).contains("Rust 测试失败"));
        accept(&mut ws, &detail, 12).await;
        assert!(p.view().unwrap().qq_receipt.as_ref().unwrap().accepted_at.is_some());
        wake.notify_one();
        transmit(&mut ws, friend(3, "详情1")).await;
        let old = receive(&mut ws).await;
        assert!(message(&old).contains("简报详情 #1"));
        accept(&mut ws, &old, 13).await;
        transmit(&mut ws, quoted(4, 11, "怎么验证")).await;
        let clarify = receive(&mut ws).await;
        assert!(message(&clarify).contains("包含多项") && message(&clarify).contains(code));
        accept(&mut ws, &clarify, 14).await;
        ws.close(None).await.unwrap();
    };
    let (result, ()) = timeout(LIMIT, async { tokio::join!(worker.connect(), serve) }).await.unwrap();
    assert!(result.unwrap_err().contains("中断"));
    p.refresh().unwrap();
    let book = p.view().unwrap();
    assert!(!book.qq_receipt.as_ref().unwrap().uncertain);
    assert!(batch(&p, &book, Utc::now()).items.is_empty());
}

#[tokio::test]
async fn losing_the_send_receipt_never_replays_the_push_after_restart() {
    let (service, dir) = (Briefings::default(), tempfile::tempdir().unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (p, mut worker) = attach(&service, &dir, &listener);
    publish(&p, 2);
    let serve = async {
        let mut ws = server(&listener, BOT).await;
        let login = receive(&mut ws).await;
        verify_login(&mut ws, &login, BOT).await;
        let push = receive(&mut ws).await;
        assert!(message(&push).contains("新增 1 条"));
        ws.close(None).await.unwrap();
    };
    let (result, ()) = timeout(LIMIT, async { tokio::join!(worker.connect(), serve) }).await.unwrap();
    assert!(result.is_err());
    let restarted = Project::new(KEY.into(), p.directory.clone());
    restarted.refresh().unwrap();
    let book = restarted.view().unwrap();
    let receipt = book.qq_receipt.as_ref().unwrap();
    assert!(receipt.uncertain && receipt.accepted_at.is_none());
    assert!(batch(&restarted, &book, Utc::now()).items.is_empty());
}

#[tokio::test]
async fn replayed_requests_cannot_restore_a_cancelled_watch_after_restart() {
    let (service, dir) = (Briefings::default(), tempfile::tempdir().unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (p, mut worker) = attach(&service, &dir, &listener);
    let add = friend(88001122, "关注 Redis 故障");
    let again = friend(88001123, "关注 Redis");
    let initial = async {
        let mut ws = server(&listener, BOT).await;
        for (id, event, expected) in
            [(1, add.clone(), "G001"), (2, again.clone(), "已在关注列表"), (3, friend(88001124, "取消关注 G001"), "已取消")]
        {
            transmit(&mut ws, event).await;
            let reply = receive(&mut ws).await;
            assert!(message(&reply).contains(expected));
            accept(&mut ws, &reply, id).await;
        }
        ws.close(None).await.unwrap();
    };
    let (result, ()) = timeout(LIMIT, async { tokio::join!(worker.connect(), initial) }).await.unwrap();
    assert!(result.is_err());
    let restarted = Arc::new(Project::new(KEY.into(), p.directory.clone()));
    restarted.refresh().unwrap();
    let channel = restarted.view().unwrap().qq.clone().unwrap();
    let mut worker = Worker::new(&restarted, channel, Default::default()).unwrap();
    let replay = async {
        let mut ws = server(&listener, BOT).await;
        transmit(&mut ws, add).await;
        transmit(&mut ws, again).await;
        transmit(&mut ws, friend(88001125, "关注列表")).await;
        let reply = receive(&mut ws).await;
        assert!(message(&reply).contains("还没有关注事项"), "{}", message(&reply));
        accept(&mut ws, &reply, 4).await;
        transmit(&mut ws, friend(88001126, "关注 Redis 故障")).await;
        let reply = receive(&mut ws).await;
        assert!(message(&reply).contains("已关注") && message(&reply).contains("G002"));
        accept(&mut ws, &reply, 5).await;
        ws.close(None).await.unwrap();
    };
    let (result, ()) = timeout(LIMIT, async { tokio::join!(worker.connect(), replay) }).await.unwrap();
    assert!(result.is_err());
    let stored = fs::read_to_string(p.directory.join(STORE)).unwrap();
    assert!(!contains_any(&stored, &["88001122", "88001123", "关注 Redis 故障"]));
}

#[tokio::test]
async fn recheck_bot_and_binding_immediately_before_an_unsolicited_send() {
    for unbind in [false, true] {
        let (service, dir) = (Briefings::default(), tempfile::tempdir().unwrap());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (p, mut worker) = attach(&service, &dir, &listener);
        publish(&p, 2);
        let serve = async {
            let mut ws = server(&listener, BOT).await;
            let login = receive(&mut ws).await;
            if unbind {
                p.apply(Action::DisableQq).unwrap();
            }
            verify_login(&mut ws, &login, if unbind { BOT } else { BOT + 1 }).await;
            assert!(!matches!(ws.next().await, Some(Ok(Message::Text(_)))));
        };
        let (result, ()) = timeout(LIMIT, async { tokio::join!(worker.connect(), serve) }).await.unwrap();
        if unbind {
            assert_eq!(result.unwrap_err(), CANCELLED);
            assert!(p.view().unwrap().qq_receipt.is_none());
        } else {
            assert!(result.unwrap_err().contains("账号已变"));
            assert!(!p.view().unwrap().qq_receipt.as_ref().unwrap().uncertain);
        }
    }
}

#[tokio::test]
async fn watches_follow_the_bound_friends_original_check_through_the_same_socket() {
    let (service, dir) = (Briefings::default(), tempfile::tempdir().unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (p, mut worker) = attach(&service, &dir, &listener);
    let wake = worker.wake.clone();
    let serve = async {
        let mut ws = server(&listener, BOT).await;
        let mut outside = friend(1, "关注用户数据上传");
        outside["user_id"] = json!(OWNER + 1);
        outside["sender"]["user_id"] = json!(OWNER + 1);
        transmit(&mut ws, outside).await;
        for (id, text, expected) in
            [(2, "最近简报", "最近 1 条"), (3, "详情 1", "简报详情"), (4, "帮我记住这个问题", "已关注"), (5, "关注列表", "G001")]
        {
            transmit(&mut ws, friend(id, text)).await;
            if id == 4 {
                transmit(&mut ws, friend(id, "关注支付重试")).await;
            }
            let reply = receive(&mut ws).await;
            assert!(message(&reply).contains(expected), "{text}: {}", message(&reply));
            accept(&mut ws, &reply, 300 + id).await;
        }
        let rows = p.status(false).unwrap();
        assert_eq!(rows["qq"]["watches"].as_array().unwrap().len(), 1);
        assert_eq!(rows["qq"]["watches"][0]["title"], "原失败检查");
        let current = failed(1, hour(9));
        let mut other = unit(2, "");
        other.session_id = "unrelated".into();
        add_check(&mut other, TestStatus::Passed);
        let mut same = unit(3, "");
        add_check(&mut same, TestStatus::Passed);
        cognition_store::save(&p.directory, KEY, &snap(vec![current.clone(), other.clone()])).unwrap();
        p.refresh().unwrap();
        assert_eq!(p.status(false).unwrap()["qq"]["watches"][0]["status"], "等待新证据");
        cognition_store::save(&p.directory, KEY, &snap(vec![current, other, same])).unwrap();
        p.refresh().unwrap();
        assert_eq!(p.status(false).unwrap()["qq"]["watches"][0]["status"], "原检查已通过");
        wake.notify_one();
        let login = receive(&mut ws).await;
        verify_login(&mut ws, &login, BOT).await;
        let follow = receive(&mut ws).await;
        let body = message(&follow);
        assert!(body.contains("关注 G001") && body.contains("原检查已通过") && body.contains("相同会话"), "{body}");
        accept(&mut ws, &follow, 330).await;
        for (id, text, expected) in
            [(6, "关注 G001", "原检查已通过"), (7, "现在呢", "原检查已通过"), (8, "取消关注 G001", "已取消"), (9, "关注列表", "还没有关注事项")]
        {
            transmit(&mut ws, friend(id, text)).await;
            let reply = receive(&mut ws).await;
            assert!(message(&reply).contains(expected), "{text}: {}", message(&reply));
            accept(&mut ws, &reply, 400 + id).await;
        }
        let stored = fs::read_to_string(p.directory.join(STORE)).unwrap();
        assert!(!contains_any(&stored, &["帮我记住", "private/login", "sk-FAKE", "unrelated", "支付重试"]));
        ws.close(None).await.unwrap();
    };
    let (result, ()) = timeout(Duration::from_secs(12), async { tokio::join!(worker.connect(), serve) }).await.unwrap();
    assert!(result.unwrap_err().contains("中断"));
}
