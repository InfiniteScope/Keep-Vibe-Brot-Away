//! Probe the boundary between a successful API call and a recipient seeing
//! a catalogue. Synthetic data and an ephemeral loopback socket only.
use super::*;

fn attach(service: &Briefings, project: &Arc<Project>, port: u16, owner: u64) -> Worker {
    let channel = Channel::seal(KEY, port, BOT, owner, TOKEN.into()).unwrap();
    let preview = project.preview(Proposal::Qq { channel: channel.clone() }).unwrap();
    service.apply_channel(project, Action::Confirm { token: preview["token"].as_str().unwrap().into() }).unwrap();
    Worker::new(project, channel, Default::default()).unwrap()
}

async fn acknowledge(ws: &mut Ws, request: &Value, id: i64) -> String {
    assert_eq!(request["action"], "send_private_msg");
    transmit(ws, json!({"status":"ok","retcode":0,"echo":request["echo"],"data":{"message_id":-id}})).await;
    request["params"]["message"][0]["data"]["text"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn accepted_but_unseen_page_is_repeatable_and_keeps_the_same_numbers() {
    let (service, dir) = (Briefings::default(), tempfile::tempdir().unwrap());
    let mut units = (1..=7).map(|n| unit(n, "ui.rs")).collect_vec();
    units[3] = unit(4, "auth.rs");
    let p = project_for(&service, &dir, &snap(units));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut worker = attach(&service, &p, listener.local_addr().unwrap().port(), OWNER);
    let serve = async {
        let mut ws = server(&listener, BOT).await;
        let mut received = Vec::new();
        for (n, cmd) in ["最近简报", "下一页", "重发本页", "详情4", "下一页"].into_iter().enumerate() {
            let n = (n + 1) as i64;
            transmit(&mut ws, friend(n, cmd)).await;
            let reply = receive(&mut ws).await;
            assert_eq!(reply["params"]["user_id"], OWNER);
            received.push(acknowledge(&mut ws, &reply, n).await);
        }
        assert!(received[0].contains("最近 7 条"));
        assert_eq!(received[1], received[2]);
        assert!(received[2].contains("4. ") && received[2].contains("登录与身份验证") && !received[2].contains("7. "));
        assert!(received[3].contains("简报详情 #4") && received[3].contains("登录与身份验证"));
        assert!(received[4].contains("7. "));
        ws.close(None).await.unwrap();
    };
    let (result, ()) = timeout(LIMIT, async { tokio::join!(worker.connect(), serve) }).await.unwrap();
    assert!(result.unwrap_err().contains("中断"));
}

#[tokio::test]
async fn queued_detail_dies_with_its_grant_and_the_next_owner_cannot_reuse_its_number() {
    let (service, dir) = (Briefings::default(), tempfile::tempdir().unwrap());
    let p = project_for(&service, &dir, &snap(vec![unit(1, "login.rs")]));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut old = attach(&service, &p, port, OWNER);
    let other = OWNER + 1;
    let rebind = async {
        let mut ws = server(&listener, BOT).await;
        transmit(&mut ws, friend(1, "最近简报")).await;
        let catalogue = receive(&mut ws).await;
        // The reader must process this request while still waiting for the
        // first receipt. Revoke before releasing the receipt.
        transmit(&mut ws, friend(2, "详情1")).await;
        p.apply(Action::DisableQq).unwrap();
        let new = attach(&service, &p, port, other);
        assert!(acknowledge(&mut ws, &catalogue, 1).await.contains("最近 1 条"));
        let frame = ws.next().await;
        assert!(!matches!(frame, Some(Ok(Message::Text(_)))));
        new
    };
    let (result, mut new) = timeout(LIMIT, async { tokio::join!(old.connect(), rebind) }).await.unwrap();
    assert_eq!(result.unwrap_err(), CANCELLED);
    let verify = async {
        let mut ws = server(&listener, BOT).await;
        let mut event = friend(3, "详情1");
        event["user_id"] = json!(other);
        event["sender"]["user_id"] = json!(other);
        transmit(&mut ws, event).await;
        let stale = receive(&mut ws).await;
        assert_eq!(stale["params"]["user_id"], other);
        assert_eq!(acknowledge(&mut ws, &stale, 3).await, REFRESH);
        ws.close(None).await.unwrap();
    };
    let (result, ()) = timeout(LIMIT, async { tokio::join!(new.connect(), verify) }).await.unwrap();
    assert!(result.unwrap_err().contains("中断"));
}

#[tokio::test]
async fn new_bot_on_an_open_socket_cannot_consume_a_private_catalogue() {
    let (service, dir) = (Briefings::default(), tempfile::tempdir().unwrap());
    let p = project_for(&service, &dir, &snap(vec![unit(1, "login.rs")]));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut worker = attach(&service, &p, listener.local_addr().unwrap().port(), OWNER);
    let serve = async {
        let mut ws = server(&listener, BOT).await;
        transmit(&mut ws, friend(1, "最近简报")).await;
        let catalogue = receive(&mut ws).await;
        assert!(acknowledge(&mut ws, &catalogue, 1).await.contains("最近 1 条"));
        let mut event = friend(2, "详情1");
        event["self_id"] = json!(BOT + 1);
        transmit(&mut ws, event).await;
        transmit(&mut ws, friend(3, "帮助")).await;
        let only = receive(&mut ws).await;
        assert_eq!(acknowledge(&mut ws, &only, 3).await, HELP);
        ws.close(None).await.unwrap();
    };
    let (result, ()) = timeout(LIMIT, async { tokio::join!(worker.connect(), serve) }).await.unwrap();
    assert!(result.unwrap_err().contains("中断"));
}
