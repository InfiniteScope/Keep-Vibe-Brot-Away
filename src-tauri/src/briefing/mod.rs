//! RFC-0004. Independent, rebuildable reading views over committed cognition.
//! Background workers do not take the event/queue lock or await a channel.
mod desktop;
mod mobile;
mod model;
mod pages;
mod qq;
mod qr;
mod recovery;
mod research;
mod rss;
mod vault;

pub(crate) use desktop::*;
pub(crate) use model::{Topic, check_brief};
pub(crate) use recovery::{last_committed, recover};

use crate::cognition_store::{self, CognitionSnapshot};
use crate::prelude::*;
use chrono_tz::Tz;
use model::{BriefItem, Reading, Time, Verification, hex};

const STORE: &str = "briefings.json";
const INVALID: &str = "简报记录不可读或版本不匹配。已暂停投递，请检查本地快照。";
const WRITE_ERROR: &str = "简报尚未保存，请检查本地目录权限和可用空间。";
const UNAVAILABLE: &str = "简报尚未就绪，请刷新后再试。";
const CANCELLED: &str = "授权或简报已变化，已取消本次写入。";
type Result<T> = std::result::Result<T, &'static str>;

queries! { nonce() -> String = uuid::Uuid::new_v4().simple().to_string(); }

queries! { public_name(text: &str, max: usize, extra: &str) -> bool =
    !text.is_empty() && text.trim() == text && text.chars().count() <= max
        && text.chars().all(|c| c.is_alphanumeric() || extra.contains(c));
}

records! { derive(Default, PartialEq, Eq) #[serde(deny_unknown_fields)]
    pub(crate) struct Preferences { alias: String, timezone: String, learning: bool }
}

// Existing grants only permit the old catalogue. Each extra capability is
// opt-in and belongs to this pairing, never to a QQ account globally.
records! { derive(PartialEq, Eq, Debug) #[serde(deny_unknown_fields)]
    pub(crate) struct QqOptions {
        mode: String, daily_hour: u8, quiet_start: u8, quiet_end: u8,
        dialogue: bool, source: bool, model: bool,
        #[serde(default)] excerpts: bool,
    }
}

impl Default for QqOptions {
    fn default() -> Self {
        Self {
            mode: "off".into(),
            daily_hour: 20,
            quiet_start: 22,
            quiet_end: 8,
            dialogue: false,
            source: false,
            model: false,
            excerpts: false,
        }
    }
}

impl QqOptions {
    fn valid(&self) -> bool {
        matches!(self.mode.as_str(), "off" | "quiet" | "standard" | "live")
            && [self.daily_hour, self.quiet_start, self.quiet_end].iter().all(|h| *h < 24)
            && (self.dialogue || !(self.model || self.source))
            && (!self.excerpts || self.source && self.model)
    }

    fn inactive(&self) -> bool {
        self == &Self::default()
    }
}

impl Preferences {
    queries! { zone(&self) -> Option<Tz> = self.timezone.parse().ok(); }

    fn validate(&self) -> Result<()> {
        let blocked = ["sk-", "token", "secret", "password", "bearer", "github-", "localhost", "api-key"];
        let name = self.alias.to_ascii_lowercase();
        let safe = public_name(&name, 20, "- ") && !contains_any(&name, &blocked);
        reject_if!(!safe, "请输入 1 至 20 个字的公开别名，只用文字、数字、空格或短横线，请勿填写密钥。");
        reject_if!(!self.timezone.is_empty() && self.zone().is_none(), "时区不存在。请输入 Asia/Shanghai 等 IANA 时区，或留空跟随系统。");
        Ok(())
    }
}

records! { derive(PartialEq, Eq)
    #[derive(Debug)] struct Mark { brief_id: String, revision: u32 }
    struct Binding { target: vault::Target, generation: String }

    #[derive(Default)] #[serde(deny_unknown_fields)] struct Book {
        version: u32, key: String, preferences: Preferences, items: Vec<BriefItem>,
        #[serde(skip)] mobile: Vec<mobile::Edition>, rss: Option<rss::Feed>,
        #[serde(skip)] questions: Vec<qq::Question>,
        #[serde(skip)] qq_alerts: Vec<mobile::Edition>,
        #[serde(skip)] file_hash: Option<blake3::Hash>,
        #[serde(default, skip_serializing_if = "Option::is_none")] pages: Option<pages::Channel>,
        #[serde(default, skip_serializing_if = "Option::is_none")] qq: Option<qq::Channel>,
        #[serde(default, skip_serializing_if = "QqOptions::inactive")] qq_options: QqOptions,
        #[serde(default, skip_serializing_if = "Option::is_none")] qq_receipt: Option<qq::Receipt>,
        #[serde(default, skip_serializing_if = "Option::is_none")] qq_revision: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")] qq_excerpts_target: Option<String>,
        #[serde(default, skip_serializing_if = "qq::watch::List::empty")] qq_watches: qq::watch::List,
        vault: Option<Binding>,
        #[serde(default, skip_serializing_if = "Option::is_none")] vault_attempt: Option<vault::Intent>,
        // Highest committed revision by stable destination and brief_id.
        exported: BTreeMap<String, BTreeMap<String, u32>>,
    }
}

queries! { in Mark; matches(&self, item: &BriefItem) -> bool = self.brief_id == item.brief_id && self.revision == item.revision; }
queries! { in BriefItem; mark(&self) -> Mark = Mark { brief_id: self.brief_id.clone(), revision: self.revision }; }
impl Book {
    fn qq_revision(&self) -> String {
        // Keep the draft valid across unrelated event and delivery updates.
        short_id(serde_json::to_vec(&(&self.key, &self.qq, &self.qq_options, &self.qq_revision)).unwrap(), 32)
    }

    fn new(key: &str) -> Self {
        let preferences = Preferences { alias: format!("项目 {}", &key[..6]), ..Default::default() };
        Self { version: 1, key: key.into(), preferences, ..Default::default() }
    }

    fn valid_items(&self, key: &str) -> bool {
        let project = format!("proj_{key}");
        let mut originals = HashMap::new();
        for item in &self.items {
            return_if!(item.project_id != project || !(1..u32::MAX).contains(&item.revision), false);
            if item.correction_of.is_none() {
                return_if!(!item.brief_id.strip_prefix("brief-").is_some_and(|id| hex(id, 24)), false);
                return_if!(originals.insert(&item.brief_id, item.revision).is_some(), false);
            }
        }
        // Rebuild keeps one notice per original. Its GUID retains the revision
        // that first issued it, even when the original is subsequently edited.
        for item in &self.items {
            let Some(parent) = &item.correction_of else { continue };
            let Some(current) = originals.remove(parent) else { return false };
            let Some((id, n)) = item.brief_id.rsplit_once("-c") else { return false };
            return_if!(id != parent || n.starts_with(['0', '+']) || !n.parse::<u32>().is_ok_and(|v| (2..=current).contains(&v)), false);
        }
        true
    }

    fn valid(&self, key: &str) -> bool {
        let identity = self.version == 1 && self.key == key && self.preferences.validate().is_ok();
        let feeds = || self.rss.as_ref().is_none_or(rss::Feed::valid) && self.pages.as_ref().is_none_or(pages::Channel::valid);
        identity
            && feeds()
            && self.qq.as_ref().is_none_or(qq::Channel::valid)
            && self.qq_options.valid()
            && self.qq_watches.valid(self)
            && self.qq_revision.as_ref().is_none_or(|id| hex(id, 32))
            && self.qq_excerpts_target.as_ref().is_none_or(|id| hex(id, 32))
            && self.qq_options.excerpts == self.qq_excerpts_target.is_some()
            && (self.qq.is_some() || (self.qq_options.inactive() && self.qq_revision.is_none()))
            && (self.qq_options.mode != "off") == self.qq_receipt.is_some()
            && self.qq_receipt.as_ref().is_none_or(qq::Receipt::valid)
            && self.vault.as_ref().is_none_or(|v| v.target.validate() && hex(&v.generation, 32))
            && self.vault_attempt.as_ref().is_none_or(vault::Intent::valid)
            && self.valid_items(key)
    }

    queries! {
        // Only RSS needs an additional GUID for readers ignoring edits.
        enabled(&self, item: &BriefItem) -> bool =
            item.correction_of.is_none() && (!item.learning || self.preferences.learning);
        visible(&self) -> impl Iterator<Item = &BriefItem> = self.items.iter().filter(|i| self.enabled(i));
        granted(&self, id: &str) -> bool = self.rss.as_ref().is_some_and(|feed| feed.credentials.iter().any(|c| c.id == id));
    }

    // Rebuild the published marks even when the credentials did not change.
    fn publish(&mut self) -> bool {
        let Some(feed) = &mut self.rss else { return false };
        let prior = std::mem::take(&mut feed.published);
        feed.published = rss::recent(&self.items, self.preferences.learning).into_iter().map(BriefItem::mark).collect();
        prior != feed.published
    }

    fn feed_items<'a>(&'a self, feed: &'a rss::Feed) -> impl Iterator<Item = &'a BriefItem> {
        self.items.iter().filter(|i| (!i.learning || self.preferences.learning) && feed.published.iter().any(|m| m.matches(i)))
    }

    fn unwritten<'a>(&'a self, target: &str) -> impl Iterator<Item = (&'a BriefItem, Option<u32>)> + use<'a> {
        let exported = self.exported.get(target);
        self.visible().filter_map(move |item| {
            let last = exported.and_then(|map| map.get(&item.brief_id)).copied();
            (last.unwrap_or(0) < item.revision).then_some((item, last))
        })
    }
}

records! { runtime struct Project {
    key: String, directory: PathBuf,
    app: std::sync::Weak<AppState>,
    current: RwLock<Option<Arc<Book>>>, writer: Mutex<()>, export_worker: Mutex<()>,
    refresh_gate: tokio::sync::Mutex<()>,
    recovered: RwLock<BTreeMap<String, review::Page>>,
    export_error: Mutex<Option<&'static str>>, preview: Mutex<Option<desktop::Preview>>,
    // In-memory receipt per active credential. No URL, address or client identity.
    simulation: Mutex<Option<qq::Session>>, fetched: Mutex<BTreeMap<String, model::Time>>,
    pairing: Mutex<Option<qq::Pending>>, bot: qq::Bot,
    publisher: pages::Publisher, holds: Mutex<BTreeMap<String, (i64, i64)>>,
    // Export, recovery and publication jobs may own the last Project after
    // both the desktop state and the scheduling service have been dropped.
    lease: Option<Arc<crate::state::lease::Writer>>,
} }

impl Project {
    queries! {
        new(key: String, directory: PathBuf) -> Self = Self { key, directory, ..Default::default() };
        view(&self) -> Option<Arc<Book>> = self.current.read().clone();
    }

    fn record_fetch(&self, id: &str, time: model::Time) {
        let current = self.current.read();
        when!(current.as_ref().is_some_and(|book| book.granted(id)) => self.fetched.lock().insert(id.to_owned(), time));
    }

    // The profile lock covers that physical profile, not a directory linked
    // into it after startup. Check both components before reading or writing.
    fn check_directory(&self) -> io::Result<()> {
        if let Some(lease) = &self.lease {
            lease.verify_root()?;
            let projects = self.directory.parent().ok_or(io::ErrorKind::InvalidInput)?;
            crate::state::lease::check_directory(projects)?;
            crate::state::lease::check_directory(&self.directory)?;
        }
        Ok(())
    }

    fn read_disk(&self) -> Result<Option<Vec<u8>>> {
        match self.check_directory() {
            Ok(()) => cognition_store::read_bytes(&self.directory.join(STORE)).map_err(|_| INVALID),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            _ => Err(INVALID),
        }
    }

    fn pause(&self) {
        *self.current.write() = None;
        *self.preview.lock() = None;
    }

    // Under writer. Atomic replacement alone would allow an older preview or
    // receipt to overwrite a damaged book or restore a revoked authorization.
    fn check_disk(&self, expected: Option<blake3::Hash>) -> Result<()> {
        if self.read_disk().is_ok_and(|bytes| bytes.as_deref().map(blake3::hash) == expected) {
            return Ok(());
        }
        self.pause();
        Err("本机简报已更改或不可读，已暂停投递。请刷新简报，若仍失败请检查 briefings.json。")
    }

    fn checked_view(&self) -> Result<Arc<Book>> {
        let _lock = self.writer.lock();
        let book = self.view().ok_or(UNAVAILABLE)?;
        self.check_disk(book.file_hash)?;
        Ok(book)
    }

    fn save(&self, book: Book) -> Result<()> {
        self.check_disk(self.view().ok_or(UNAVAILABLE)?.file_hash)?;
        self.persist(book)
    }

    // Caller holds writer and checked the disk once before committing.
    fn persist(&self, mut book: Book) -> Result<()> {
        reject_if!(!book.valid(&self.key), INVALID);
        let bytes = serde_json::to_vec(&book).map_err(|_| WRITE_ERROR)?;
        if self.check_directory().is_err() {
            self.pause();
            return Err(INVALID);
        }
        match cognition_store::write_atomic(&self.directory.join(STORE), &bytes) {
            Ok(()) => {}
            Err(cognition_store::CognitionStoreError::Durability { .. }) => {
                log::warn!("briefing target=local error=directory-sync")
            }
            Err(_) => return Err(WRITE_ERROR),
        }
        book.file_hash = Some(blake3::hash(&bytes));
        let mut current = self.current.write();
        self.fetched.lock().retain(|id, _| book.granted(id));
        *current = Some(Arc::new(book));
        Ok(())
    }

    fn refresh(&self) -> Result<()> {
        self.refresh_with(None)
    }

    fn refresh_with(&self, scan: Option<qq::watch::Scan>) -> Result<()> {
        let _lock = self.writer.lock();
        self.rebuild(scan).inspect_err(|_| self.pause())
    }

    fn rebuild(&self, scan: Option<qq::watch::Scan>) -> Result<()> {
        let bytes = self.read_disk()?;
        let expected = bytes.as_deref().map(blake3::hash);
        let old = bytes.as_deref().map(serde_json::from_slice::<Book>).transpose().map_err(|_| INVALID)?;
        drop(bytes);
        reject_if!(old.as_ref().is_some_and(|b| !b.valid(&self.key)), INVALID);
        let (new, mut book) = (old.is_none(), old.unwrap_or_else(|| Book::new(&self.key)));
        when!(new => *self.preview.lock() = None);
        self.check_directory().map_err(|_| INVALID)?;
        let snapshot = cognition_store::load(&self.directory, &self.key).map_err(|_| INVALID)?;
        reject_if!(snapshot.is_none() && !book.items.is_empty(), INVALID);
        let prior = std::mem::take(&mut book.items);
        let mut watch_changed = false;
        if let Some(s) = snapshot {
            book.items = model::rebuild(&s, &prior, book.preferences.zone());
            book.mobile = mobile::build_for(self, &s, &book.items);
            when!(let Some(channel) = &mut book.pages => channel.observe_recoveries(&s, &book.mobile));
            book.questions = qq::questions(&s, &self.recovered.read());
            book.qq_alerts = qq::dependencies(&s);
            watch_changed = book.advance_watches(self, &s, scan);
            book.watch_editions();
        }
        let marks_changed = book.publish();
        if new || marks_changed || watch_changed || book.items != prior {
            self.check_disk(expected)?;
            return self.persist(book);
        }
        book.file_hash = expected;
        *self.current.write() = Some(Arc::new(book));
        Ok(())
    }

    fn export(&self) -> Result<()> {
        // Disk operations on the selected Vault cannot block feed readers.
        let _worker = self.export_worker.lock();
        let book = self.recover_vault(self.checked_view()?)?;
        let Some(binding) = &book.vault else { return Ok(()) };
        let (target, mut conflict) = (binding.target.id(), false);
        for (item, previous) in book.unwritten(&target) {
            let authorized =
                |b: &Book| b.vault.as_ref() == Some(binding) && b.preferences == book.preferences && b.visible().any(|current| current == item);
            reject_if!(!self.view().is_some_and(|b| authorized(&b)), CANCELLED);
            let text = vault::markdown(&book.preferences.alias, item, previous);
            let mut staged = vault::Staged::write(&binding.target, &book.key, item, &text).map_err(|_| vault::OFFLINE)?;
            // Serialize the last authorization check, no-clobber commit and
            // receipt with revocation. Staging intentionally runs outside it.
            let _lock = self.writer.lock();
            let current = self.view().ok_or(CANCELLED)?;
            reject_if!(!authorized(&current), CANCELLED);
            self.check_disk(current.file_hash)?;
            let mut next = (*current).clone();
            next.vault_attempt = Some(staged.intent(self, &current, item).map_err(|_| vault::OFFLINE)?);
            self.persist(next.clone())?;
            #[cfg(test)]
            crate::state::process_tests::checkpoint(Path::new("vault-note.md"), "staged");
            self.check_disk(self.view().ok_or(CANCELLED)?.file_hash)?;
            reject_if!(!staged.in_destination(&binding.target, &book.key, item).map_err(|_| vault::OFFLINE)?, vault::OFFLINE);
            next.vault_attempt = None;
            if let Err(error) = staged.commit() {
                self.save(next)?;
                if error.kind() == io::ErrorKind::AlreadyExists {
                    conflict = true;
                    continue;
                }
                return Err("无法安全创建笔记，请确认 Vault 支持硬链接。");
            }
            // Keep the second name until the receipt is durable, including
            // on a local write failure that returns without killing the app.
            staged.cleanup = false;
            #[cfg(test)]
            crate::state::process_tests::checkpoint(Path::new("vault-note.md"), "linked");
            reject_if!(!staged.linked().map_err(|_| vault::OFFLINE)?, vault::CONFLICT);
            next.exported.entry(target.clone()).or_default().insert(item.brief_id.clone(), item.revision);
            self.save(next)?;
            staged.cleanup = true;
        }
        reject_if!(conflict, vault::CONFLICT);
        Ok(())
    }

    fn schedule_export(self: &Arc<Self>) {
        self.publisher.schedule(self);
        *self.export_error.lock() = None;
        return_if!(!self.view().is_some_and(|b| b.vault.is_some()));
        let project = self.clone();
        spawn_blocking(move || {
            let result = project.export();
            return_if!(result == Err(CANCELLED));
            *project.export_error.lock() = result.inspect_err(|_| log::warn!("briefing target=obsidian error=export")).err();
        });
    }
}

records! { runtime pub(crate) struct Briefings {
    app: std::sync::OnceLock<std::sync::Weak<AppState>>,
    projects: RwLock<BTreeMap<String, Arc<Project>>>, listener: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
    qq_grant: Mutex<()>, lease: Option<Arc<crate::state::lease::Writer>>,
} }

impl Drop for Briefings {
    fn drop(&mut self) {
        if let Some(task) = self.listener.get_mut().take() {
            task.abort();
        }
    }
}

impl Briefings {
    pub(crate) fn with_lease(lease: Arc<crate::state::lease::Writer>) -> Self {
        Self {
            projects: Default::default(),
            listener: Default::default(),
            qq_grant: Default::default(),
            lease: Some(lease),
            app: Default::default(),
        }
    }

    pub(crate) fn attach(&self, state: &Arc<AppState>) {
        let _ = self.app.set(Arc::downgrade(state));
    }

    queries! { projects(&self) -> Vec<Arc<Project>> = self.projects.read().values().cloned().collect(); }

    // A missing view during startup or a failed refresh is not a revocation.
    // Check the saved binding without rebuilding the project or starting I/O
    // on any channel. Only a new grant needs the disk fallback.
    fn check_qq_owner(&self, project: &Project, app: &str, granting: bool) -> Result<()> {
        for other in self.projects().into_iter().filter(|p| p.key != project.key) {
            let claimed = if let Some(book) = other.view() {
                book.qq.as_ref().is_some_and(|q| q.app == app)
            } else if granting {
                const UNVERIFIED: &str = "无法核对其他项目的 QQ 授权，请先检查本机简报记录。";
                let Some(bytes) = other.read_disk().map_err(|_| UNVERIFIED)? else { continue };
                let book: Book = serde_json::from_slice(&bytes).map_err(|_| UNVERIFIED)?;
                reject_if!(!book.valid(&other.key), UNVERIFIED);
                book.qq.is_some_and(|q| q.app == app)
            } else {
                false
            };
            reject_if!(claimed, "该 QQ 机器人已绑定其他项目，请在那里解绑后重试。");
        }
        Ok(())
    }

    fn project(&self, key: &str, directory: PathBuf) -> Result<Arc<Project>> {
        reject_if!(!hex(key, 16), "无效项目。");
        let create = || {
            Arc::new(Project {
                lease: self.lease.clone(),
                app: self.app.get().cloned().unwrap_or_default(),
                ..Project::new(key.to_owned(), directory)
            })
        };
        Ok(self.projects.write().entry(key.to_owned()).or_insert_with(create).clone())
    }

    fn sync_listener(self: &Arc<Self>) -> Result<()> {
        let mut running = self.listener.lock();
        if !self.projects().iter().any(|p| p.view().is_some_and(|b| b.rss.is_some())) {
            when!(let Some(task) = running.take() => task.abort());
        } else if running.is_none() {
            let listener = std::net::TcpListener::bind(rss::ADDRESS)
                .and_then(|l| l.set_nonblocking(true).map(|_| l))
                .map_err(|_| "RSS 本机端口不可用，请检查端口占用后重试。")?;
            let service = Arc::downgrade(self);
            let router = rss::router(self);
            *running = Some(spawn(async move {
                when!(let Ok(l) = tokio::net::TcpListener::from_std(listener) => _ = axum::serve(l, router).await);
                when!(let Some(service) = service.upgrade() => *service.listener.lock() = None);
                log::warn!("briefing target=rss error=listener");
            }));
        }
        Ok(())
    }

    fn sync_channels(self: &Arc<Self>, project: &Arc<Project>) {
        project.bot.schedule(self, project, false);
        let _ = self.sync_listener().inspect_err(|_| log::warn!("briefing target=rss error=bind"));
        project.schedule_export();
    }

    pub(crate) fn schedule<'a>(self: &Arc<Self>, key: &str, directory: PathBuf, history: impl Iterator<Item = &'a NormalizedEvent>) {
        let Ok(project) = self.project(key, directory) else { return };
        history.for_each(|event| self.activity(key, &event.activity_key(), event.active_since(), event.ts));
        let service = self.clone();
        spawn(async move {
            // Never hold the settings or book writer lock across a Git read.
            let _guard = project.refresh_gate.lock().await;
            let scan = qq::watch::scan(&project).await;
            let p = project.clone();
            let _ = spawn_blocking(move || {
                let _ = p.refresh_with(scan).inspect_err(|_| log::warn!("briefing target=local error=refresh"));
                service.sync_channels(&p);
            })
            .await;
        });
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use tests::mobile::verify_history;
#[cfg(test)]
pub(crate) use tests::test_vault_export;
