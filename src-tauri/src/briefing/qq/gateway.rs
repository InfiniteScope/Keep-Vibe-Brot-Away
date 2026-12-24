//! One background task per confirmed binding. Dropping it also closes the
//! connection. Reconnects retain the private catalogue and recent event IDs.
use super::{onebot::OneBot, pairing::Credentials, *};
use std::{sync::Weak, time::Instant};

records! { view derive(Default)
    pub(super) struct State {
        pub online: bool, pub error: Option<&'static str>, pub received_at: Option<Time>, pub replied_at: Option<Time>,
    }
}

type Status = Arc<Mutex<State>>;

#[derive(Default)]
pub(in crate::briefing) struct Bot(Mutex<Option<Job>>);

struct Job {
    channel: Channel,
    state: Status,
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
            *slot = Some(Job { channel: c.clone(), state, task: None });
            return;
        }
        if !retry && slot.as_ref().is_some_and(|j| j.task.is_some() && Some(&j.channel) == channel.as_ref()) {
            return;
        }
        *slot = None;
        if let Some(channel) = channel {
            let state = Status::default();
            let worker = Worker::new(project, channel.clone(), state.clone());
            let status = state.clone();
            let task = spawn(async move {
                match worker {
                    Ok(mut worker) => worker.run().await,
                    Err(error) => status.lock().error = Some(error),
                }
            });
            *slot = Some(Job { channel, state, task: Some(task) });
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
        Ok(Self { project: Arc::downgrade(project), channel, credentials, state, session, seen: VecDeque::new() })
    }

    fn current(&self) -> Option<Arc<Book>> {
        self.project.upgrade()?.view().filter(|b| b.qq.as_ref() == Some(&self.channel))
    }

    pub(super) async fn connect(&mut self) -> Result<()> {
        let owner = self.credentials.owner;
        let mut client = OneBot::connect(self.channel.port, &self.credentials.token, Some(owner)).await?;
        reject_if!(client.bot != self.credentials.bot, "NapCat 当前登录的机器人与绑定时不同，已停止回复。请切回原账号。");
        {
            let mut state = self.state.lock();
            state.online = true;
            state.error = None;
        }
        log::info!("briefing target=qq event=ready");
        loop {
            let request = client.next().await?;
            if !request.fresh() || self.seen.contains(&request.id) {
                continue;
            }
            let book = self.current().ok_or(CANCELLED)?;
            let mut next = self.session.clone();
            let identity = Identity {
                application: client.bot.to_string(),
                sender: request.user.to_string(),
                conversation: request.user.to_string(),
                private: true,
            };
            let Some(text) = next.reply(&identity, &book, &request.text, Utc::now()) else { continue };
            self.seen.push_back(request.id);
            if self.seen.len() > 256 {
                self.seen.pop_front();
            }
            self.state.lock().received_at = Some(Utc::now());
            reject_if!(self.current().as_ref() != Some(&book), CANCELLED);
            if let Err(error) = client.reply(&request, &text).await {
                log::warn!("briefing target=qq error=reply");
                self.state.lock().error = Some(error);
                continue;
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
