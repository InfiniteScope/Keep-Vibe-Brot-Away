//! A login alone is not a grant. Wait for a fresh one-time code from a friend,
//! show masked identities and an immutable preview, then require desktop consent.
use super::{onebot::OneBot, *};
use crate::crypto::Wrapped;
use rand::{Rng, rngs::OsRng};
use std::time::Instant;

const PURPOSE: &[u8] = b"kvba.qq.onebot.v1";
const EXPIRED: &str = "配对码已失效，请重新连接。";
const TTL: Duration = Duration::from_secs(300);

records! { actions pub(crate) enum PairAction {
    Start { port: u16, #[serde(default)] token: String }, Poll { ticket: String }, Cancel { ticket: String },
} }
records! { sealed derive(Clone, PartialEq, Eq)
    pub(crate) struct Channel {
        pub(in crate::briefing) app: String, pub(super) port: u16, bot_hint: String, owner_hint: String, wrapped: Wrapped,
    }
}
records! { sealed pub(super) struct Credentials { pub bot: u64, pub owner: u64, pub token: String } }

pub(super) fn tail(id: u64) -> String {
    format!("{:04}", id % 10000)
}

impl Channel {
    pub(super) fn seal(key: &str, port: u16, bot: u64, owner: u64, token: String) -> Result<Self> {
        reject_if!(bot == owner || bot < 10000 || owner < 10000, "请用自己的 QQ 好友账号完成配对。");
        let (app, bot_hint, owner_hint) = (short_id(bot.to_string(), 32), tail(bot), tail(owner));
        let value = serde_json::to_vec(&Credentials { bot, owner, token }).map_err(|_| UNAVAILABLE)?;
        let wrapped = Wrapped::seal(PURPOSE, &format!("{key}|{app}|{port}|{bot_hint}|{owner_hint}"), &value)?;
        Ok(Self { app, port, bot_hint, owner_hint, wrapped })
    }

    pub(in crate::briefing) fn valid(&self) -> bool {
        let hint = |s: &str| s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit());
        hex(&self.app, 32)
            && self.port >= 1024
            && hint(&self.bot_hint)
            && hint(&self.owner_hint)
            && (17..=2048).contains(&self.wrapped.ciphertext.len())
    }

    pub(super) fn open(&self, key: &str) -> Option<Credentials> {
        let aad = format!("{key}|{}|{}|{}|{}", self.app, self.port, self.bot_hint, self.owner_hint);
        serde_json::from_slice(&self.wrapped.open(PURPOSE, &aad)?).ok()
    }

    pub(in crate::briefing) fn destination(&self) -> String {
        format!("机器人尾号 {} · 好友尾号 {} · 本机端口 {}", self.bot_hint, self.owner_hint, self.port)
    }

    pub(in crate::briefing) fn preview(&self, book: &Book) -> Value {
        let identity = Identity::desktop();
        let sample = Session::confirm(&book.key, identity.clone()).and_then(|mut s| s.reply(&identity, book, "最近简报", Utc::now()));
        json!({ "path":self.destination(), "count":book.visible().count(), "sample":sample })
    }
}

pub(in crate::briefing) struct Pending {
    ticket: String,
    started: Instant,
    result: Arc<Mutex<Option<Result<Channel>>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Pending {
    async fn create(project: String, port: u16, token: String) -> Result<(Self, Value)> {
        let mut client = OneBot::connect(port, &token, None).await?;
        let ticket = nonce();
        let code = format!("KVBA {:08}", OsRng.gen_range(0..100_000_000u32));
        let display = json!({"ticket":ticket,"code":code,"bot":tail(client.bot),"ttlSeconds":TTL.as_secs()});
        let result = Arc::new(Mutex::new(None));
        let slot = result.clone();
        let task = tokio::spawn(async move {
            let listen = async {
                loop {
                    let message = client.next().await?;
                    if message.fresh() && message.text == code {
                        return Channel::seal(&project, port, client.bot, message.user, token);
                    }
                }
            };
            let result = tokio::time::timeout(TTL, listen).await.unwrap_or(Err(EXPIRED));
            *slot.lock() = Some(result);
        });
        Ok((Self { ticket, started: Instant::now(), result, task }, display))
    }
}

impl Project {
    pub(in crate::briefing) async fn pair_qq(&self, action: PairAction) -> Result<Value> {
        match action {
            PairAction::Start { port, token } => {
                reject_if!(self.view().ok_or(UNAVAILABLE)?.qq.is_some(), "请先解绑当前项目的 QQ 机器人。");
                let (pending, display) = Pending::create(self.key.clone(), port, token).await?;
                *self.pairing.lock() = Some(pending);
                Ok(display)
            }
            PairAction::Cancel { ticket } => {
                self.pairing.lock().take_if(|p| p.ticket == ticket);
                Ok(Value::Null)
            }
            PairAction::Poll { ticket } => {
                let mut slot = self.pairing.lock();
                let pending = slot.as_ref().filter(|p| p.ticket == ticket).ok_or(EXPIRED)?;
                if pending.started.elapsed() >= TTL {
                    *slot = None;
                    return Err(EXPIRED);
                }
                let Some(result) = pending.result.lock().take() else { return Ok(Value::Null) };
                *slot = None;
                self.preview(Proposal::Qq { channel: result? })
            }
        }
    }
}
