//! RFC-0004. Independent, rebuildable reading views over committed cognition.
//! Background workers do not take the event/queue lock or await a channel.
mod desktop;
mod model;
mod qq;
mod rss;
mod vault;

pub(crate) use desktop::*;

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};

use chrono_tz::Tz;
use model::{hex, BriefItem};
use serde::{Deserialize, Serialize};

use crate::cognition_store;

const STORE: &str = "briefings.json";
const INVALID: &str = "简报记录不可读或版本不匹配。已暂停投递，请检查本地快照。";
const WRITE_ERROR: &str = "简报尚未保存，请检查本地目录权限和可用空间。";
const UNAVAILABLE: &str = "简报尚未就绪，请刷新后再试。";
const CANCELLED: &str = "授权或简报已变化，已取消本次写入。";
type Result<T> = std::result::Result<T, &'static str>;

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Preferences {
    alias: String,
    timezone: String,
    learning: bool,
}

impl Preferences {
    fn zone(&self) -> Option<Tz> {
        self.timezone.parse().ok()
    }

    fn validate(&self) -> Result<()> {
        let alias = &self.alias;
        if alias.is_empty()
            || alias.trim() != alias
            || alias.chars().count() > 20
            || !alias
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | ' '))
            || [
                "sk-",
                "token",
                "secret",
                "password",
                "bearer",
                "github-",
                "localhost",
                "api-key",
            ]
            .iter()
            .any(|s| alias.to_ascii_lowercase().contains(s))
        {
            return Err(
                "请输入 1 至 20 个字的公开别名，只用文字、数字、空格或短横线，请勿填写密钥。",
            );
        }
        if !self.timezone.is_empty() && self.zone().is_none() {
            return Err("时区不存在。请输入 Asia/Shanghai 等 IANA 时区，或留空跟随系统。");
        }
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
struct Mark {
    brief_id: String,
    revision: u32,
}

impl From<&BriefItem> for Mark {
    fn from(item: &BriefItem) -> Self {
        Self {
            brief_id: item.brief_id.clone(),
            revision: item.revision,
        }
    }
}

impl Mark {
    fn matches(&self, item: &BriefItem) -> bool {
        self.brief_id == item.brief_id && self.revision == item.revision
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Binding {
    target: vault::Target,
    generation: String,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Book {
    version: u32,
    key: String,
    preferences: Preferences,
    items: Vec<BriefItem>,
    rss: Option<rss::Feed>,
    vault: Option<Binding>,
    // Highest committed revision by stable destination and brief_id.
    exported: BTreeMap<String, BTreeMap<String, u32>>,
}

impl Book {
    fn new(key: &str) -> Self {
        Self {
            version: 1,
            key: key.into(),
            preferences: Preferences {
                alias: format!("项目 {}", &key[..6]),
                timezone: String::new(),
                learning: false,
            },
            items: Vec::new(),
            rss: None,
            vault: None,
            exported: BTreeMap::new(),
        }
    }

    fn valid(&self, key: &str) -> bool {
        self.version == 1
            && self.key == key
            && self.preferences.validate().is_ok()
            && self.rss.as_ref().is_none_or(rss::Feed::valid)
            && self
                .vault
                .as_ref()
                .is_none_or(|v| v.target.validate() && hex(&v.generation, 32))
            && self.items.iter().all(|i| {
                i.project_id == format!("proj_{key}")
                    && i.revision > 0
                    && i.revision < u32::MAX
                    && i.brief_id
                        .strip_prefix("brief-")
                        .is_some_and(|s| match s.split_once("-c") {
                            Some((id, n)) => {
                                hex(id, 24)
                                    && n.parse::<u32>().is_ok()
                                    && n.bytes().all(|b| b.is_ascii_digit())
                            }
                            None => hex(s, 24),
                        })
            })
    }

    fn enabled(&self, item: &BriefItem) -> bool {
        // Only RSS needs an additional GUID for readers ignoring edits.
        item.correction_of.is_none() && (!item.learning || self.preferences.learning)
    }

    fn visible(&self) -> impl Iterator<Item = &BriefItem> {
        self.items.iter().filter(|i| self.enabled(i))
    }

    fn publish(&mut self) {
        if let Some(feed) = &mut self.rss {
            feed.publish(&self.items, self.preferences.learning);
        }
    }

    fn feed_items<'a>(&'a self, feed: &'a rss::Feed) -> impl Iterator<Item = &'a BriefItem> {
        self.items.iter().filter(|i| {
            (!i.learning || self.preferences.learning)
                && feed.published.iter().any(|m| m.matches(i))
        })
    }

    fn previous(&self, target: &str, item: &BriefItem) -> Option<u32> {
        self.exported.get(target)?.get(&item.brief_id).copied()
    }
}

struct Project {
    key: String,
    directory: PathBuf,
    current: RwLock<Option<Arc<Book>>>,
    writer: Mutex<()>,
    export_worker: Mutex<()>,
    export_error: Mutex<Option<&'static str>>,
    preview: Mutex<Option<desktop::Preview>>,
    simulation: Mutex<Option<qq::Session>>,
}

impl Project {
    fn new(key: String, directory: PathBuf) -> Self {
        Self {
            key,
            directory,
            current: RwLock::default(),
            writer: Mutex::default(),
            export_worker: Mutex::default(),
            export_error: Mutex::default(),
            preview: Mutex::default(),
            simulation: Mutex::default(),
        }
    }

    fn view(&self) -> Option<Arc<Book>> {
        self.current.read().unwrap().clone()
    }

    fn load(&self) -> Result<Option<Book>> {
        let bytes = match fs::read(self.directory.join(STORE)) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(INVALID),
        };
        let book: Book = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
        if !book.valid(&self.key) {
            return Err(INVALID);
        }
        Ok(Some(book))
    }

    // Serialized by writer. Publish to readers only after atomic replacement.
    fn save(&self, book: Book) -> Result<()> {
        if !book.valid(&self.key) {
            return Err(INVALID);
        }
        let bytes = serde_json::to_vec(&book).map_err(|_| WRITE_ERROR)?;
        let temp = self
            .directory
            .join(format!(".briefings.{}.tmp", uuid::Uuid::new_v4().simple()));
        match cognition_store::write_and_replace(&temp, &self.directory.join(STORE), &bytes) {
            Ok(()) => {}
            Err(cognition_store::CognitionStoreError::Durability { .. }) => {
                log::warn!("briefing target=local error=directory-sync")
            }
            Err(_) => {
                let _ = fs::remove_file(temp);
                return Err(WRITE_ERROR);
            }
        }
        *self.current.write().unwrap() = Some(Arc::new(book));
        Ok(())
    }

    fn refresh(&self) -> Result<()> {
        let _lock = self.writer.lock().unwrap();
        let outcome = self.rebuild();
        if outcome.is_err() {
            *self.current.write().unwrap() = None;
        }
        outcome
    }

    fn rebuild(&self) -> Result<()> {
        let previous = self.load()?;
        let mut book = previous.clone().unwrap_or_else(|| Book::new(&self.key));
        let snapshot = cognition_store::load(&self.directory, &self.key).map_err(|_| INVALID)?;
        match snapshot {
            Some(snapshot) => {
                book.items = model::rebuild(&snapshot, &book.items, book.preferences.zone());
            }
            None if !book.items.is_empty() => return Err(INVALID),
            None => {}
        }
        book.publish();
        if Some(&book) != previous.as_ref() {
            self.save(book)
        } else {
            *self.current.write().unwrap() = Some(Arc::new(book));
            Ok(())
        }
    }

    fn export(&self) -> Result<()> {
        // Disk operations on the selected Vault cannot block feed readers.
        let _worker = self.export_worker.lock().unwrap();
        let book = self.view().ok_or(UNAVAILABLE)?;
        let Some(binding) = &book.vault else {
            return Ok(());
        };
        let target = binding.target.id();
        let mut conflict = false;
        for item in book.visible() {
            let previous = book.previous(&target, item);
            if previous.is_some_and(|rev| rev >= item.revision) {
                continue;
            }
            let authorized = |b: &Book| {
                b.vault.as_ref() == Some(binding)
                    && b.preferences == book.preferences
                    && b.visible().any(|current| current == item)
            };
            if !self.view().is_some_and(|b| authorized(&b)) {
                return Err(CANCELLED);
            }
            let text = vault::markdown(&book.preferences.alias, item, previous);
            let staged = vault::Staged::write(&binding.target, &book.key, item, &text)
                .map_err(|_| "Vault 不可用、不可写或含目录链接。已暂停导出。")?;
            // Serialize the last authorization check, no-clobber commit and
            // receipt with revocation. Staging intentionally runs outside it.
            let _lock = self.writer.lock().unwrap();
            let current = self.view().ok_or(CANCELLED)?;
            if !authorized(&current) {
                return Err(CANCELLED);
            }
            if let Err(error) = staged.commit() {
                if error.kind() == io::ErrorKind::AlreadyExists {
                    conflict = true;
                    continue;
                }
                return Err("无法安全创建笔记，请确认 Vault 支持硬链接。");
            }
            let mut next = (*current).clone();
            next.exported
                .entry(target.clone())
                .or_default()
                .insert(item.brief_id.clone(), item.revision);
            self.save(next)?;
        }
        if conflict {
            return Err("有同名笔记，已保留原文。请检查文件冲突。");
        }
        Ok(())
    }

    fn schedule_export(self: &Arc<Self>) {
        *self.export_error.lock().unwrap() = None;
        if !self.view().is_some_and(|b| b.vault.is_some()) {
            return;
        }
        let project = self.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let result = project.export();
            if result != Err(CANCELLED) {
                *project.export_error.lock().unwrap() = result.err();
                if result.is_err() {
                    log::warn!("briefing target=obsidian error=export");
                }
            }
        });
    }
}

#[derive(Default)]
pub(crate) struct Briefings {
    projects: RwLock<BTreeMap<String, Arc<Project>>>,
    listener: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
}

impl Briefings {
    fn projects(&self) -> Vec<Arc<Project>> {
        self.projects.read().unwrap().values().cloned().collect()
    }

    fn project(&self, key: &str, directory: PathBuf) -> Result<Arc<Project>> {
        if !hex(key, 16) {
            return Err("无效项目。");
        }
        Ok(self
            .projects
            .write()
            .unwrap()
            .entry(key.to_owned())
            .or_insert_with(|| Arc::new(Project::new(key.to_owned(), directory)))
            .clone())
    }

    fn sync_listener(self: &Arc<Self>) -> Result<()> {
        let mut running = self.listener.lock().unwrap();
        if !self
            .projects()
            .iter()
            .any(|p| p.view().is_some_and(|b| b.rss.is_some()))
        {
            if let Some(task) = running.take() {
                task.abort();
            }
        } else if running.is_none() {
            let listener = std::net::TcpListener::bind(rss::ADDRESS)
                .and_then(|l| {
                    l.set_nonblocking(true)?;
                    Ok(l)
                })
                .map_err(|_| "RSS 本机端口不可用，请检查端口占用后重试。")?;
            let service = self.clone();
            *running = Some(tauri::async_runtime::spawn(async move {
                if let Ok(l) = tokio::net::TcpListener::from_std(listener) {
                    let _ = axum::serve(l, rss::router(service.clone())).await;
                }
                *service.listener.lock().unwrap() = None;
                log::warn!("briefing target=rss error=listener");
            }));
        }
        Ok(())
    }

    pub(crate) fn schedule(self: &Arc<Self>, key: &str, directory: PathBuf) {
        let Ok(project) = self.project(key, directory) else {
            return;
        };
        let service = self.clone();
        tauri::async_runtime::spawn_blocking(move || {
            if project.refresh().is_err() {
                log::warn!("briefing target=local error=refresh");
            }
            if service.sync_listener().is_err() {
                log::warn!("briefing target=rss error=bind");
            }
            project.schedule_export();
        });
    }
}

#[cfg(test)]
mod tests;
