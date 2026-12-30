//! A single forward OneBot v11 connection to a loopback port. The client only
//! issues get_login_info, get_status and plain-text messages to a verified friend.
use super::*;
use futures_util::{SinkExt, StreamExt};
use tokio::{
    net::TcpStream,
    sync::Notify,
    time::{Instant, timeout, timeout_at},
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{Message, client::IntoClientRequest, http::HeaderValue, protocol::WebSocketConfig},
};

const CONNECT: &str = "无法连接本机 OneBot。请先登录 NapCat，核对正向 WebSocket 端口和访问令牌。";
const AUTH: &str = "OneBot 拒绝了连接，请检查端口和访问令牌。";
const FORMAT: &str = "未收到有效的 OneBot v11 响应。请确认使用正向 WebSocket 服务。";
const OFFLINE: &str = "机器人已离线，请在 NapCat 中重新登录。";
const LOST: &str = "与本机 OneBot 的连接已中断。";
const TIMEOUT: &str = "OneBot 响应超时，请检查 NapCat 的连接状态。";
const REPLY: &str = "NapCat 未确认发送成功，请检查好友关系和机器人状态。";
const IO_LIMIT: Duration = Duration::from_secs(8);
const PING: Duration = Duration::from_secs(25);

pub(super) struct Private {
    pub id: i64,
    pub user: u64,
    pub time: i64,
    pub text: String,
    pub reply_to: Option<i64>,
}

fn integer(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| value.as_str()?.parse().ok())
}

fn account(value: &Value) -> Option<u64> {
    u64::try_from(integer(value)?).ok().filter(|id| (10000..=999_999_999_999).contains(id))
}

impl Private {
    pub(super) fn parse(event: &Value, bot: u64) -> Option<Self> {
        if event["post_type"] != "message"
            || event["message_type"] != "private"
            || event["sub_type"] != "friend"
            || account(&event["self_id"])? != bot
            || event.get("group_id").is_some()
        {
            return None;
        }
        let user = account(&event["user_id"])?;
        if user == bot || event["sender"].get("user_id").is_some_and(|id| account(id) != Some(user)) {
            return None;
        }
        // Only the reference ID matters. The quoted body, sender and any
        // additional metadata are untrusted and never become user input.
        let (text, reply_to) = match &event["message"] {
            Value::String(s) => (s.as_str(), None),
            Value::Array(parts) => match parts.as_slice() {
                [plain] if plain["type"] == "text" => (plain["data"]["text"].as_str()?, None),
                [quote, plain] if quote["type"] == "reply" && plain["type"] == "text" => {
                    (plain["data"]["text"].as_str()?, Some(integer(&quote["data"]["id"])?))
                }
                _ => return None,
            },
            _ => return None,
        };
        let text = text.trim();
        if text.is_empty() || text.len() > 2048 || text.to_ascii_lowercase().contains("[cq:") {
            return None;
        }
        Some(Self { id: integer(&event["message_id"])?, time: integer(&event["time"])?, user, text: text.into(), reply_to })
    }

    pub(super) fn fresh(&self) -> bool {
        (-30..120).contains(&Utc::now().timestamp().saturating_sub(self.time))
    }
}

pub(super) struct OneBot {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    pub bot: u64,
    next_ping: Instant,
    queue: VecDeque<Private>,
    owner: Option<u64>,
}

impl OneBot {
    pub(super) async fn connect(port: u16, token: &str, owner: Option<u64>) -> Result<Self> {
        reject_if!(port < 1024, "请输入 1024 到 65535 之间的本机端口。");
        reject_if!(token.len() > 512 || !token.bytes().all(|b| b.is_ascii_graphic()), "请检查 OneBot 访问令牌。");
        let mut request = format!("ws://127.0.0.1:{port}/").into_client_request().map_err(|_| CONNECT)?;
        if !token.is_empty() {
            let mut header = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| AUTH)?;
            header.set_sensitive(true);
            request.headers_mut().insert("Authorization", header);
        }
        let max = Some(1024 * 1024);
        let config = WebSocketConfig::default().max_frame_size(max).max_message_size(max);
        let connect = connect_async_with_config(request, Some(config), false);
        let (socket, _) = timeout(IO_LIMIT, connect)
            .await
            .map_err(|_| CONNECT)?
            .map_err(|error| if matches!(error, tokio_tungstenite::tungstenite::Error::Http(_)) { AUTH } else { CONNECT })?;
        let mut client = Self { socket, bot: 0, next_ping: Instant::now() + PING, queue: VecDeque::new(), owner };
        let login = client.call("get_login_info", json!({})).await?;
        client.bot = account(&login["user_id"]).ok_or(FORMAT)?;
        client.check().await?;
        Ok(client)
    }

    async fn check(&mut self) -> Result<()> {
        let status = self.call("get_status", json!({})).await?;
        reject_if!(status["online"] != true || status["good"] == false, OFFLINE);
        self.next_ping = Instant::now() + PING;
        Ok(())
    }

    // An unsolicited message has no fresh incoming event to establish self_id.
    pub(super) async fn verify_bot(&mut self) -> Result<()> {
        let login = self.call("get_login_info", json!({})).await?;
        reject_if!(account(&login["user_id"]) != Some(self.bot), "机器人账号已变，已停止推送。");
        Ok(())
    }

    async fn read(&mut self) -> Result<Value> {
        loop {
            let msg = self.socket.next().await.ok_or(LOST)?.map_err(|_| LOST)?;
            match msg {
                Message::Close(_) => return Err(LOST),
                Message::Text(_) | Message::Binary(_) => return serde_json::from_slice(&msg.into_data()).map_err(|_| FORMAT),
                _ => continue,
            }
        }
    }

    fn accept(&self, value: &Value) -> Option<Private> {
        // During pairing no owner is known. A quote is never a pairing code.
        Private::parse(value, self.bot).filter(|m| self.owner.map_or(m.reply_to.is_none(), |owner| owner == m.user) && m.fresh())
    }

    // OneBot interleaves events and API receipts. Match the exact random echo,
    // preserving only a small number of eligible private texts in flight.
    async fn call(&mut self, action: &str, params: Value) -> Result<Value> {
        let echo = nonce();
        let request = json!({"action":action, "params":params, "echo":echo});
        let deadline = Instant::now() + IO_LIMIT;
        let send = self.socket.send(Message::Text(request.to_string().into()));
        timeout_at(deadline, send).await.map_err(|_| TIMEOUT)?.map_err(|_| LOST)?;
        loop {
            let mut value = timeout_at(deadline, self.read()).await.map_err(|_| TIMEOUT)??;
            if value["echo"] == echo {
                reject_if!(
                    value["status"] != "ok" || integer(&value["retcode"]) != Some(0),
                    if action == "send_private_msg" { REPLY } else { FORMAT }
                );
                return Ok(value["data"].take());
            }
            if self.queue.len() < 16
                && let Some(m) = self.accept(&value)
            {
                self.queue.push_back(m);
            }
        }
    }

    pub(super) async fn next(&mut self) -> Result<Private> {
        self.next_until(&Notify::new(), None).await?.ok_or(LOST)
    }

    // Wait for a scheduling signal only while reading an idle socket.
    // Never cancel a status call or a send while waiting for its echo.
    pub(super) async fn next_until(&mut self, wake: &Notify, due: Option<Instant>) -> Result<Option<Private>> {
        loop {
            let now = Instant::now();
            if due.is_some_and(|at| now >= at) {
                return Ok(None);
            }
            if let Some(m) = self.queue.pop_front() {
                return Ok(Some(m));
            }
            if now >= self.next_ping {
                self.check().await?;
                continue;
            }
            let deadline = due.map_or(self.next_ping, |at| at.min(self.next_ping));
            tokio::select! {
                _ = wake.notified() => return Ok(None),
                _ = tokio::time::sleep_until(deadline) => {},
                packet = self.read() => if let Some(m) = self.accept(&packet?) {
                    return Ok(Some(m));
                },
            }
        }
    }

    pub(super) async fn reply(&mut self, incoming: &Private, text: &str) -> Result<i64> {
        reject_if!(self.owner != Some(incoming.user) || !incoming.fresh(), REPLY);
        self.send_to_owner(text).await
    }

    pub(super) async fn send_to_owner(&mut self, text: &str) -> Result<i64> {
        let owner = self.owner.ok_or(REPLY)?;
        reject_if!(text.is_empty() || text.len() > 4000, REPLY);
        let params = json!({"user_id":owner, "message":[{"type":"text","data":{"text":text}}]});
        let data = self.call("send_private_msg", params).await?;
        integer(&data["message_id"]).ok_or(REPLY)
    }
}
