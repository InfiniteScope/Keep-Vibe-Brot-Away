use super::*;
use crate::briefing::tests::{KEY, project_for, snap, unit};
use futures_util::{SinkExt, StreamExt};
use gateway::{State, Worker};
use onebot::Private;
use tokio::{
    net::{TcpListener, TcpStream},
    time::timeout,
};
use tokio_tungstenite::{
    WebSocketStream, accept_hdr_async,
    tungstenite::{
        Message,
        handshake::server::{Request, Response},
    },
};

mod boundaries;
mod options;
mod push;
mod questions;
mod replay;

const BOT: u64 = 10001000;
const OWNER: u64 = 20002000;
const TOKEN: &str = "example-onebot-test-token";
const OTHER_KEY: &str = "9876543210abcdef";
const LIMIT: Duration = Duration::from_secs(4);

#[tokio::test]
#[ignore = "requires a logged-in local OneBot v11 server on port 3001 without an access token"]
async fn napcat_login_status_read_only() {
    // Only get_login_info and get_status. Never print the account, pair or send a message.
    let client = onebot::OneBot::connect(3001, "", None).await.unwrap();
    assert!(client.bot >= 10000);
}

fn bind(key: &str) -> Channel {
    Channel::seal(key, 3001, BOT, OWNER, TOKEN.into()).unwrap()
}

#[test]
fn credentials_are_project_bound_and_cannot_be_injected_through_ipc() {
    let channel = bind(KEY);
    assert!(channel.open(OTHER_KEY).is_none());
    assert_eq!(channel.open(KEY).unwrap().owner, OWNER);
    let serialized = serde_json::to_string(&channel).unwrap();
    assert!(!contains_any(&serialized, &[TOKEN, &OWNER.to_string(), &BOT.to_string()]));
    assert!(serde_json::from_value::<Proposal>(json!({"kind":"qq","channel":channel})).is_err());
    assert!(serde_json::from_value::<PairAction>(json!({"kind":"start","port":3001,"host":"example.org"})).is_err());
    assert!(Channel::seal(KEY, 3001, BOT, BOT, TOKEN.into()).is_err());
    let mut changed = channel;
    changed.port = 8888;
    assert!(changed.open(KEY).is_none());
}

#[test]
fn prevent_cross_project_reuse_and_restore_or_revoke_locally() {
    let (service, dir) = (Briefings::default(), tempfile::tempdir().unwrap());
    let p = project_for(&service, &dir, &snap(vec![unit(1, "login.rs")]));
    let other = service.project(OTHER_KEY, dir.path().join(OTHER_KEY)).unwrap();
    fs::create_dir(&other.directory).unwrap();
    other.refresh().unwrap();
    let grant = |p: &Arc<Project>| {
        let preview = p.preview(Proposal::Qq { channel: bind(&p.key) }).unwrap();
        assert!(!contains_any(&preview.to_string(), &[TOKEN, &OWNER.to_string(), "login.rs"]));
        service.apply_channel(p, Action::Confirm { token: preview["token"].as_str().unwrap().to_owned() })
    };
    grant(&p).unwrap();
    assert!(grant(&other).is_err());
    assert!(other.view().unwrap().qq.is_none());
    let restarted = Project::new(KEY.into(), p.directory.clone());
    restarted.refresh().unwrap();
    assert_eq!(restarted.view().unwrap().qq.as_ref().unwrap().open(KEY).unwrap().token, TOKEN);
    p.apply(Action::DisableQq).unwrap();
    restarted.refresh().unwrap();
    assert!(restarted.view().unwrap().qq.is_none());
    grant(&other).unwrap();
}

#[test]
fn a_paused_or_loading_project_keeps_its_confirmed_bot_until_revocation() {
    let (service, dir) = (Briefings::default(), tempfile::tempdir().unwrap());
    let p = project_for(&service, &dir, &snap(vec![unit(1, "login.rs")]));
    let other = service.project(OTHER_KEY, dir.path().join(OTHER_KEY)).unwrap();
    fs::create_dir(&other.directory).unwrap();
    other.refresh().unwrap();
    let grant = |service: &Briefings, p: &Arc<Project>, bot| {
        let channel = Channel::seal(&p.key, 3001, bot, OWNER, TOKEN.into()).unwrap();
        let preview = p.preview(Proposal::Qq { channel }).unwrap();
        service.apply_channel(p, Action::Confirm { token: preview["token"].as_str().unwrap().to_owned() })
    };
    grant(&service, &p, BOT).unwrap();
    let original = fs::read(p.directory.join(STORE)).unwrap();
    p.pause();
    assert!(grant(&service, &other, BOT).is_err());
    assert!(p.view().is_none() && other.view().unwrap().qq.is_none());
    assert_eq!(fs::read(p.directory.join(STORE)).unwrap(), original);
    // A registered project may still be waiting for its first refresh.
    let restarted = Briefings::default();
    let waiting = restarted.project(KEY, p.directory.clone()).unwrap();
    let ready = restarted.project(OTHER_KEY, other.directory.clone()).unwrap();
    ready.refresh().unwrap();
    assert!(grant(&restarted, &ready, BOT).is_err());
    assert!(waiting.view().is_none());
    fs::write(waiting.directory.join(STORE), "{unfinished").unwrap();
    assert!(grant(&restarted, &ready, BOT).is_err());
    assert!(ready.view().unwrap().qq.is_none());
    fs::write(waiting.directory.join(STORE), original).unwrap();
    grant(&restarted, &ready, BOT + 1).unwrap();
    ready.apply(Action::DisableQq).unwrap();
    waiting.refresh().unwrap();
    waiting.apply(Action::DisableQq).unwrap();
    grant(&restarted, &ready, BOT).unwrap();

    // Reproduce two saved bindings from an older version. Both checks
    // fail before creating a background worker. No live connection here.
    let channel = bind(KEY);
    let preview = waiting.preview(Proposal::Qq { channel: channel.clone() }).unwrap();
    waiting.apply(Action::Confirm { token: preview["token"].as_str().unwrap().to_owned() }).unwrap();
    assert!(restarted.check_qq_owner(&waiting, &channel.app, false).is_err());
    assert!(restarted.check_qq_owner(&ready, &channel.app, false).is_err());
    waiting.apply(Action::DisableQq).unwrap();
    restarted.check_qq_owner(&ready, &channel.app, false).unwrap();
}

#[test]
fn mobile_detail_spacing_and_full_width_digits_are_unambiguous() {
    for command in ["详情1", "详情 1", "详情　１", "详情  １", "详情\u{a0}1", "详情\u{202f}1"] {
        assert_eq!(detail_index(command), Some(0));
    }
    assert_eq!(detail_index("详情１０"), Some(9));
    for command in ["详情", "详情０", "详情-1", "详情+1", "详情1 2", "详情\n1", "详情1;test", "详情999999999999999999999999999"]
    {
        assert_eq!(detail_index(command), None);
    }
}

#[test]
fn recent_reports_remain_separate_from_today() {
    let (service, dir) = (Briefings::default(), tempfile::tempdir().unwrap());
    let p = project_for(&service, &dir, &snap((1..=12).map(|n| unit(n, "login.rs")).collect()));
    let book = p.view().unwrap();
    let id = Identity::desktop();
    let mut session = Session::confirm(KEY, id.clone()).unwrap();
    let now = book.items[0].updated_at + chrono::Duration::days(2);
    assert!(session.reply(&id, &book, "今日简报", now).unwrap().contains("今天有 0 条"));
    let output = session.reply(&id, &book, "最近简报", now).unwrap();
    assert!(output.contains("最近 10 条") && output.contains("下一页") && !output.contains("4. "));
    let detail = session.reply(&id, &book, "详情 1", now).unwrap();
    assert!(detail.starts_with(&format!("简报详情 #1 · {}\n", book.preferences.alias)));
    for label in ["更新于 ", "变更　", "影响　", "检查　", "下一步　", "依据　"] {
        assert_eq!(detail.matches(&format!("\n{label}")).count(), 1);
    }
    let prefs = Preferences { timezone: "Asia/Shanghai".into(), ..book.preferences.clone() };
    let mut first = book.items[0].clone();
    first.updated_at = Time::from_timestamp(0, 0).unwrap();
    assert!(render_detail(&first, &prefs, 1).contains("更新于 1970-01-01 08:00"));
    for command in ["详情1", "详情　１", "详情  1"] {
        assert_eq!(session.reply(&id, &book, command, now).unwrap(), detail);
    }
    assert!(session.reply(&id, &book, "详情 4", now).unwrap().contains("已显示"));
    assert!(session.reply(&id, &book, "下一页", now).unwrap().contains("4. "));
    assert!(session.reply(&id, &book, "详情 4", now).unwrap().contains("登录与身份验证"));
    assert!(session.reply(&id, &book, "详情4", now).unwrap().starts_with("简报详情 #4 · "));
    assert!(session.reply(&id, &book, "详情 1", now + chrono::Duration::minutes(10)).unwrap().contains("过期"));
}

fn friend(id: i64, text: &str) -> Value {
    json!({"post_type":"message","message_type":"private","sub_type":"friend","self_id":BOT,"user_id":OWNER,
        "sender":{"user_id":OWNER},"message_id":id,"time":Utc::now().timestamp(),
        "message":[{"type":"text","data":{"text":text}}]})
}

#[test]
fn only_plain_private_friend_messages_from_the_bound_bot_are_eligible() {
    let valid = friend(-1, "帮助");
    assert_eq!(Private::parse(&valid, BOT).unwrap().id, -1);
    for (field, bad) in [
        ("post_type", json!("message_sent")),
        ("message_type", json!("group")),
        ("sub_type", json!("group")),
        ("sub_type", json!("other")),
        ("group_id", json!(1234)),
        ("user_id", json!(BOT)),
        ("user_id", json!(123456)),
        ("self_id", json!(123456)),
        ("message", json!([{"type":"image"}])),
        ("message", json!([{"type":"text","data":{"text":"帮助"}},{"type":"at"}])),
        ("message_id", Value::Null),
        ("time", Value::Null),
    ] {
        let mut event = valid.clone();
        event[field] = bad;
        assert!(Private::parse(&event, BOT).is_none(), "{field}");
    }
    let mut plain = valid;
    plain["message"] = json!(" 今日简报 ");
    plain["time"] = json!(Utc::now().timestamp() - 150);
    let parsed = Private::parse(&plain, BOT).unwrap();
    assert_eq!(parsed.text, "今日简报");
    assert!(!parsed.fresh());
}

type Ws = WebSocketStream<TcpStream>;
async fn receive(socket: &mut Ws) -> Value {
    let frame = timeout(LIMIT, socket.next()).await.unwrap().unwrap().unwrap();
    serde_json::from_slice(&frame.into_data()).unwrap()
}

async fn transmit(socket: &mut Ws, data: Value) {
    socket.send(Message::Text(data.to_string().into())).await.unwrap();
}

async fn server(listener: &TcpListener, bot: u64) -> Ws {
    let (stream, _) = timeout(LIMIT, listener.accept()).await.unwrap().unwrap();
    #[expect(clippy::result_large_err, reason = "tungstenite fixes the callback's error type to an HTTP response")]
    let mut ws = accept_hdr_async(stream, |req: &Request, resp: Response| {
        assert_eq!(req.uri().path_and_query().unwrap().as_str(), "/");
        assert_eq!(req.headers()["authorization"], format!("Bearer {TOKEN}"));
        Ok(resp)
    })
    .await
    .unwrap();
    for (action, data) in [("get_login_info", json!({"user_id":bot.to_string()})), ("get_status", json!({"online":true,"good":true}))] {
        let request = receive(&mut ws).await;
        assert_eq!(request["action"], action);
        transmit(&mut ws, json!({"status":"ok","retcode":0,"echo":"other","data":{}})).await;
        transmit(&mut ws, json!({"status":"ok","retcode":0,"echo":request["echo"],"data":data})).await;
    }
    ws
}

async fn begin(p: &Arc<Project>, listener: &TcpListener) -> (Value, Ws) {
    let port = listener.local_addr().unwrap().port();
    let action = PairAction::Start { port, token: TOKEN.into() };
    let (display, ws) = tokio::join!(p.pair_qq(action), server(listener, BOT));
    (display.unwrap(), ws)
}

#[tokio::test]
async fn loopback_pairing_replies_interleaved_events_and_revocation() {
    let (service, dir) = (Briefings::default(), tempfile::tempdir().unwrap());
    let p = project_for(&service, &dir, &snap(vec![unit(1, "login.rs")]));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (display, mut pairing) = begin(&p, &listener).await;
    assert!(!contains_any(&display.to_string(), &[TOKEN, &BOT.to_string()]));
    let poll = || PairAction::Poll { ticket: display["ticket"].as_str().unwrap().into() };
    let code = display["code"].as_str().unwrap();
    let mut group = friend(1, code);
    group["message_type"] = json!("group");
    transmit(&mut pairing, group.clone()).await;
    transmit(&mut pairing, friend(2, "KVBA invalid")).await;
    assert!(p.pair_qq(poll()).await.unwrap().is_null());
    assert!(p.pair_qq(PairAction::Poll { ticket: "wrong-ticket".into() }).await.is_err());
    transmit(&mut pairing, friend(3, code)).await;
    let preview = timeout(LIMIT, async {
        loop {
            let result = p.pair_qq(poll()).await.unwrap();
            if !result.is_null() {
                break result;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(p.view().unwrap().qq.is_none());
    assert!(p.pair_qq(poll()).await.is_err());
    assert!(!preview.to_string().contains(code));
    service.apply_channel(&p, Action::Confirm { token: preview["token"].as_str().unwrap().into() }).unwrap();
    let state = Arc::new(Mutex::new(State::default()));
    let channel = p.view().unwrap().qq.clone().unwrap();
    let mut worker = Worker::new(&p, channel, state.clone()).unwrap();
    let task = tokio::spawn(async move { worker.connect().await });
    let mut ws = server(&listener, BOT).await;
    let mut other = friend(4, "帮助");
    other["user_id"] = json!(11112222);
    other["sender"]["user_id"] = other["user_id"].clone();
    group["message"] = json!("帮助");
    let mut expired = friend(5, "今日简报");
    expired["time"] = json!(Utc::now().timestamp() - 400);
    for message in [group, other, expired, friend(6, "执行终端"), friend(7, "最近简报"), friend(7, "最近简报"), friend(8, "详情１")]
    {
        transmit(&mut ws, message).await;
    }
    for expected in ["最近 1 条", "登录与身份验证"] {
        let answer = receive(&mut ws).await;
        assert_eq!(answer["action"], "send_private_msg");
        assert_eq!(answer["params"]["user_id"], OWNER);
        let segment = &answer["params"]["message"][0];
        assert_eq!(segment["type"], "text");
        let content = segment["data"]["text"].as_str().unwrap();
        assert!(content.contains(expected), "{content}");
        assert!(!contains_any(content, &["login.rs", "sk-FAKE", TOKEN, code]));
        transmit(&mut ws, json!({"status":"ok","retcode":0,"echo":answer["echo"],"data":{"message_id":-100}})).await;
    }
    transmit(&mut ws, friend(9, "帮助")).await;
    let request = receive(&mut ws).await;
    assert!(state.lock().online);
    assert!(state.lock().replied_at.is_some());
    transmit(&mut ws, json!({"status":"failed","retcode":100,"echo":request["echo"],"message":"never log remote messages"})).await;
    timeout(LIMIT, async {
        while state.lock().error.is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    p.apply(Action::DisableQq).unwrap();
    transmit(&mut ws, friend(10, "帮助")).await;
    assert_eq!(timeout(LIMIT, task).await.unwrap().unwrap().unwrap_err(), CANCELLED);
}

#[tokio::test]
async fn reconnect_retains_only_an_acknowledged_catalogue_and_ignores_replays() {
    let (service, dir) = (Briefings::default(), tempfile::tempdir().unwrap());
    let p = project_for(&service, &dir, &snap((1..=4).map(|n| unit(n, "login.rs")).collect()));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let channel = Channel::seal(KEY, listener.local_addr().unwrap().port(), BOT, OWNER, TOKEN.into()).unwrap();
    let preview = p.preview(Proposal::Qq { channel: channel.clone() }).unwrap();
    service.apply_channel(&p, Action::Confirm { token: preview["token"].as_str().unwrap().into() }).unwrap();
    let mut worker = Worker::new(&p, channel, Default::default()).unwrap();
    for reconnect in [false, true] {
        let serve = async {
            let mut ws = server(&listener, BOT).await;
            let exchanges = if reconnect {
                // A replay of the rejected request must not trigger a second send.
                transmit(&mut ws, friend(2, "下一页")).await;
                [(3, "详情 4", "请使用已显示的编号", true), (4, "详情 1", "登录与身份验证", true)]
            } else {
                [(1, "最近简报", "最近 4 条", true), (2, "下一页", "4. ", false)]
            };
            for (id, command, expected, ok) in exchanges {
                transmit(&mut ws, friend(id, command)).await;
                let reply = receive(&mut ws).await;
                assert_eq!(reply["action"], "send_private_msg");
                assert!(reply["params"]["message"][0]["data"]["text"].as_str().unwrap().contains(expected));
                let receipt = if ok {
                    json!({"status":"ok","retcode":0,"echo":reply["echo"],"data":{"message_id":-id}})
                } else {
                    json!({"status":"failed","retcode":100,"echo":reply["echo"]})
                };
                transmit(&mut ws, receipt).await;
            }
            ws.close(None).await.unwrap();
        };
        let (result, ()) = timeout(LIMIT, async { tokio::join!(worker.connect(), serve) }).await.unwrap();
        assert!(result.unwrap_err().contains("中断"));
    }
}

#[tokio::test]
async fn cancelling_an_unconfirmed_pairing_and_switching_bot_accounts_both_fail_closed() {
    let (service, dir) = (Briefings::default(), tempfile::tempdir().unwrap());
    let p = project_for(&service, &dir, &snap(vec![unit(1, "login.rs")]));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (display, _ws) = begin(&p, &listener).await;
    let ticket = display["ticket"].as_str().unwrap().to_string();
    assert_eq!(display["ttlSeconds"], 300);
    let (replacement, _new_ws) = begin(&p, &listener).await;
    let latest = replacement["ticket"].as_str().unwrap().to_owned();
    assert_ne!(ticket, latest);
    p.pair_qq(PairAction::Cancel { ticket: ticket.clone() }).await.unwrap();
    assert!(p.pair_qq(PairAction::Poll { ticket }).await.is_err());
    assert!(p.pair_qq(PairAction::Poll { ticket: latest.clone() }).await.unwrap().is_null());
    p.pair_qq(PairAction::Cancel { ticket: latest.clone() }).await.unwrap();
    assert!(p.pair_qq(PairAction::Poll { ticket: latest }).await.is_err());
    let channel = Channel::seal(KEY, listener.local_addr().unwrap().port(), BOT, OWNER, TOKEN.into()).unwrap();
    let state = Arc::new(Mutex::new(State::default()));
    let mut worker = Worker::new(&p, channel, state.clone()).unwrap();
    let (result, _) = tokio::join!(worker.connect(), server(&listener, BOT + 1));
    assert!(result.unwrap_err().contains("不同"));
    assert!(!state.lock().online);
}
