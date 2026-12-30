//! One background task per confirmed binding. Dropping it also closes the
//! connection. Reconnects retain the private catalogue and recent event IDs.
use super::{
    onebot::{OneBot, Private},
    pairing::Credentials,
    *,
};
use std::{sync::Weak, time::Instant};
use tokio::{sync::Notify, time::Instant as Deadline};

records! { view derive(Default)
    pub(super) struct State {
        pub online: bool, pub error: Option<&'static str>, pub received_at: Option<Time>, pub replied_at: Option<Time>,
        pub pushed_at: Option<Time>,
    }
}

type Status = Arc<Mutex<State>>;

#[derive(Default)]
pub(in crate::briefing) struct Bot(Mutex<Option<Job>>);

struct Job {
    channel: Channel,
    state: Status,
    wake: Arc<Notify>,
    task: Option<tauri::async_runtime::JoinHandle<()>>,
}

impl Drop for Job {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

impl Bot {
    pub(in crate::briefing) fn status(&self, channel: &Channel) -> Value {
        let job = self.0.lock();
        let state = job.as_ref().filter(|j| &j.channel == channel).map(|j| json!(*j.state.lock())).unwrap_or_else(|| json!(State::default()));
        json!({"destination":channel.destination(),"state":state})
    }

    pub(in crate::briefing) fn schedule(&self, service: &Briefings, project: &Arc<Project>, retry: bool) {
        let mut slot = self.0.lock();
        let channel = project.view().and_then(|b| b.qq.clone());
        // Older versions could save two grants for the same bot. On a
        // conflict, drop the old job and expose the reason without connecting.
        if let Some(c) = &channel
            && let Err(error) = service.check_qq_owner(project, &c.app, false)
        {
            let state = Status::default();
            state.lock().error = Some(error);
            *slot = Some(Job { channel: c.clone(), state, wake: Arc::default(), task: None });
            return;
        }
        if !retry && let Some(job) = slot.as_ref().filter(|j| j.task.is_some() && Some(&j.channel) == channel.as_ref()) {
            job.wake.notify_one();
            return;
        }
        *slot = None;
        if let Some(channel) = channel {
            let state = Status::default();
            let worker = Worker::new(project, channel.clone(), state.clone());
            let wake = worker.as_ref().map(|w| w.wake.clone()).unwrap_or_default();
            let status = state.clone();
            let task = spawn(async move {
                match worker {
                    Ok(mut worker) => worker.run().await,
                    Err(error) => status.lock().error = Some(error),
                }
            });
            *slot = Some(Job { channel, state, wake, task: Some(task) });
        }
    }
}

pub(super) struct Worker {
    project: Weak<Project>,
    channel: Channel,
    credentials: Credentials,
    state: Status,
    session: Session,
    seen: VecDeque<i64>,
    pub(super) wake: Arc<Notify>,
    sent: VecDeque<Sent>,
}

// Ephemeral IDs for this worker's acknowledged private messages only.
// A short code must still point to the exact edition after Session::recheck.
struct Sent {
    id: i64,
    at: Time,
    references: Vec<(String, String)>,
}

impl Worker {
    pub(super) fn new(project: &Arc<Project>, channel: Channel, state: Status) -> Result<Self> {
        let credentials = channel.open(&project.key).ok_or("本机无法读取 OneBot 授权，请解绑后重新配对。")?;
        let identity = Identity {
            application: credentials.bot.to_string(),
            sender: credentials.owner.to_string(),
            conversation: credentials.owner.to_string(),
            private: true,
        };
        let session = Session::confirm(&project.key, identity).ok_or(UNAVAILABLE)?;
        Ok(Self {
            project: Arc::downgrade(project),
            channel,
            credentials,
            state,
            session,
            seen: VecDeque::new(),
            wake: Arc::default(),
            sent: VecDeque::new(),
        })
    }

    fn current(&self) -> Option<Arc<Book>> {
        self.project.upgrade()?.view().filter(|b| b.qq.as_ref() == Some(&self.channel))
    }

    fn accepted(&mut self, id: i64, at: Time, references: Vec<(String, String)>) {
        if let Some(earlier) = self.sent.iter_mut().find(|s| s.id == id) {
            // A reused ID is ambiguous even if the second message was a query reply.
            earlier.references.clear();
            earlier.at = at;
            return;
        }
        self.sent.push_back(Sent { id, at, references });
        if self.sent.len() > 64 {
            self.sent.pop_front();
        }
    }

    fn respond(&self, next: &mut Session, book: &Book, request: &Private, now: Time) -> Option<String> {
        if request.user != self.credentials.owner {
            return None;
        }
        let identity = Identity {
            application: self.credentials.bot.to_string(),
            sender: request.user.to_string(),
            conversation: request.user.to_string(),
            private: true,
        };
        let Some(id) = request.reply_to else {
            return next.reply(&identity, book, &request.text, now);
        };
        if !book.qq_options.dialogue {
            return None;
        }
        let sent = self.sent.iter().find(|m| m.id == id && now >= m.at && now - m.at < chrono::Duration::minutes(10))?;
        let (code, _) = sent.references.iter().find(|(code, edition)| next.has_push(code, edition))?;
        if sent.references.len() > 1 {
            return Some(format!("这条推送包含多项。请按短号提问，例如「问 {code} 怎么验证」。"));
        }
        next.reply(&identity, book, &format!("问 {code} {}", request.text), now)
    }

    async fn publish(&mut self, client: &mut OneBot) -> Result<Option<Deadline>> {
        let book = self.current().ok_or(CANCELLED)?;
        let now = Utc::now();
        let project = self.project.upgrade().ok_or(CANCELLED)?;
        let batch = push::batch(&project, &book, now);
        let due = batch.next.map(|when| Deadline::now() + (when - now).to_std().unwrap_or_default());
        let Some(receipt) = batch.receipt else { return Ok(due) };
        if batch.items.is_empty() {
            push::claim(&project, &book, &receipt)?;
            return Ok(due);
        }
        let mut next = self.session.clone();
        next.recheck(&project, &book, now);
        let notice = push::render(&book, &batch.items, &mut next, now);
        drop(project);
        client.verify_bot().await?;
        // Login verification may race an unbind, a second turn, the start of
        // quiet hours, or a session becoming active again. Re-plan first.
        {
            let project = self.project.upgrade().ok_or(CANCELLED)?;
            let latest = self.current().ok_or(CANCELLED)?;
            if latest != book || push::batch(&project, &latest, Utc::now()).items != batch.items {
                return Ok(Some(Deadline::now()));
            }
            push::claim(&project, &book, &receipt)?;
        }
        let claimed = self.current().ok_or(CANCELLED)?;
        reject_if!(
            claimed.qq_revision() != book.qq_revision()
                || claimed.preferences != book.preferences
                || claimed.qq_receipt.as_ref() != Some(&receipt)
                || claimed.mobile != book.mobile
                || claimed.qq_alerts != book.qq_alerts,
            CANCELLED
        );
        let id = match client.send_to_owner(&notice.text).await {
            Ok(id) => id,
            Err(error) => {
                self.state.lock().error = Some(error);
                log::warn!("briefing target=qq error=push-unconfirmed");
                return Ok(due);
            }
        };
        let at = Utc::now();
        let project = self.project.upgrade().ok_or(CANCELLED)?;
        push::acknowledge(&project, &self.channel, &receipt, at)?;
        self.accepted(id, at, notice.references);
        self.session = next;
        let mut state = self.state.lock();
        state.pushed_at = Some(at);
        state.error = None;
        log::info!("briefing target=qq event=push-accepted");
        Ok(due)
    }

    pub(super) async fn connect(&mut self) -> Result<()> {
        let owner = self.credentials.owner;
        let mut client = OneBot::connect(self.channel.port, &self.credentials.token, Some(owner)).await?;
        reject_if!(client.bot != self.credentials.bot, "NapCat 当前登录的机器人与绑定时不同，已停止回复。请切回原账号。");
        {
            let book = self.current().ok_or(CANCELLED)?;
            let mut state = self.state.lock();
            state.online = true;
            state.pushed_at = book.qq_receipt.as_ref().and_then(|r| r.accepted_at);
            state.error = book.qq_receipt.as_ref().is_some_and(|r| r.uncertain).then_some("上次推送未确认，已停止自动重发。");
        }
        log::info!("briefing target=qq event=ready");
        let mut due = Some(Deadline::now());
        loop {
            let Some(request) = client.next_until(&self.wake, due).await? else {
                due = self.publish(&mut client).await?;
                continue;
            };
            if !request.fresh() || self.seen.contains(&request.id) {
                continue;
            }
            let book = self.current().ok_or(CANCELLED)?;
            // A saved watch command must not run again after a worker restart.
            // Include the event time because OneBot may reuse message IDs.
            let receipt = short_id(format!("{}|{}|{}", self.channel.app, request.id, request.time), 32);
            if book.qq_watches.received(&receipt) {
                continue;
            }
            let mut next = self.session.clone();
            let now = Utc::now();
            let project = self.project.upgrade().ok_or(CANCELLED)?;
            next.recheck(&project, &book, now);
            let Some(text) = self.respond(&mut next, &book, &request, now) else { continue };
            let command = next.edit.take();
            let (book, text) = if let Some(edit) = command.clone() {
                if !request.fresh() {
                    continue;
                }
                let expected = book.clone();
                let writer = project.clone();
                spawn_blocking(move || writer.commit_watch(&expected, edit, receipt)).await.map_err(|_| WRITE_ERROR)??
            } else {
                let text = next.enrich(&project, &book, text).await;
                (book, text)
            };
            drop(project);
            self.seen.push_back(request.id);
            if self.seen.len() > RECENT_MESSAGES {
                self.seen.pop_front();
            }
            self.state.lock().received_at = Some(Utc::now());
            let latest = self.current().ok_or(CANCELLED)?;
            reject_if!(latest != book && !command.is_some_and(|edit| edit.allows_refresh(&book, &latest)), CANCELLED);
            match client.reply(&request, &text).await {
                Ok(id) => self.accepted(id, Utc::now(), vec![]),
                Err(error) => {
                    log::warn!("briefing target=qq error=reply");
                    self.state.lock().error = Some(error);
                    continue;
                }
            }
            self.session = next;
            let mut state = self.state.lock();
            state.replied_at = Some(Utc::now());
            state.error = None;
            log::info!("briefing target=qq event=reply-accepted");
        }
    }

    async fn run(&mut self) {
        let mut delay = 2;
        while self.current().is_some() {
            let started = Instant::now();
            let error = self.connect().await.err();
            {
                let mut state = self.state.lock();
                state.online = false;
                state.error = error;
            }
            if delay == 2 {
                log::warn!("briefing target=qq error=connection");
            }
            if started.elapsed() > Duration::from_secs(90) {
                delay = 2;
            }
            tokio::time::sleep(Duration::from_secs(delay)).await;
            delay = (delay * 2).min(30);
        }
    }
}
