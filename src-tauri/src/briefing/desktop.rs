//! Settings-window-only IPC. An expiring confirmation binds the exact proposal
//! to a particular project's immutable preview, including its destination.
use super::*;
use rss::{Issue, Issued, Kind};
use std::time::Instant;

queries! { settings_only(window: &tauri::WebviewWindow) -> Result<()> = (window.label() == "settings").then_some(()).ok_or("仅设置窗口可管理简报。"); }

#[tauri::command]
pub(crate) fn briefing_projects(window: tauri::WebviewWindow, state: App<'_>) -> Result<Value> {
    settings_only(&window)?;
    let mut core = state.core.lock();
    fn name(e: &NormalizedEvent) -> &str {
        crate::events::base_name(e.project_path.trim_end_matches(['/', '\\']))
    }
    let linked = core.settings.codex_project.clone();
    let key = linked.as_deref().map(project_key);
    if let Some(id) = &key {
        core.projects.entry(id.clone()).or_default();
    }
    let mut projects = core
        .projects
        .iter()
        .map(|(k, p)| {
            (
                k.clone(),
                p.events.back().map(name).or_else(|| p.project.timeline.inventory.as_ref().map(|i| i.name.as_str())).unwrap_or("本地项目"),
            )
        })
        .collect::<BTreeMap<_, _>>();
    if let Some((id, path)) = key.as_ref().zip(linked.as_ref()) {
        projects.insert(id.clone(), crate::events::base_name(path.trim_end_matches(['/', '\\'])));
    }
    Ok(json!({"active":core.active_project.as_ref().or(key.as_ref()),"projects":projects,"linked":key}))
}

impl Project {
    fn options_revision(book: &Book, target: &Option<String>) -> String {
        let revision = book.qq_revision();
        match target {
            None => revision,
            Some(id) => short_id(format!("{revision}|{id}"), 32),
        }
    }

    pub(super) fn status(&self, listening: bool) -> Result<Value> {
        let book = self.view().ok_or(INVALID)?;
        let (now, zone) = (Utc::now(), book.preferences.zone());
        let item = |i: &BriefItem| {
            json!({
                "id":i.brief_id, "revision":i.revision, "date":model::day(i.updated_at,zone), "updatedAt":i.updated_at,
                "pending":i.pending(), "learning":i.learning, "verification":i.verification, "rechecked":i.rechecked, "correctionOf":i.correction_of,
                "sources":i.source_refs, "reading":i.reading(),
            })
        };
        let rss = book.rss.as_ref().map(|feed| {
            let fetched = self.fetched.lock();
            let credentials = feed.credentials.iter().map(|c| {
                json!({
                    "id":c.id, "issued":c.issued, "kind":c.kind, "lastFetchedAt":fetched.get(&c.id),
                })
            });
            json!({"path":format!("/feeds/{}",feed.id),"listening":listening,"credentials":credentials.collect_vec()})
        });
        let vault = book.vault.as_ref().map(|v| {
            let remaining = book.unwritten(&v.target.id()).count();
            json!({"root": v.target.root, "folder": v.target.folder, "remaining":remaining, "error": *self.export_error.lock()})
        });
        let plan = self.plan(&book, now);
        let selected = |e: &mobile::Edition| {
            json!({
                "id": e.id, "category": e.category, "at": e.due, "learning": e.learning(), "urgent": e.urgent(),
                "reading": e.reading, "title": e.reading.title, "description": e.reading.description(),
            })
        };
        Ok(json!({
            "key":book.key, "preferences":book.preferences, "today":model::day(now,zone), "items":book.visible().map(item).collect_vec(),
            "selected":plan.ready.into_iter().map(selected).collect_vec(), "next":plan.next,
            "address":rss::ADDRESS, "rss":rss, "vault":vault,
            "pages":book.pages.as_ref().map(|channel| self.publisher.status(channel)),
            "qq":book.qq.as_ref().map(|channel| {
                let mut status = self.bot.status(channel);
                status["options"] = json!(book.qq_options);
                let target = research::target(self);
                status["revision"] = json!(Self::options_revision(&book, &target));
                status["watchRevision"] = json!(book.watch_revision());
                status["watches"] = book.qq_watches.rows();
                let stale = book.qq_options.excerpts && book.qq_excerpts_target != target;
                status["excerptsStale"] = json!(stale);
                if stale {
                    status["options"]["excerpts"] = json!(false);
                }
                status
            }),
        }))
    }
}

records! { actions
    pub(crate) enum Proposal {
        Preferences { preferences: Preferences }, Rss,
        ReaderLink { origin: String, #[serde(default)] selected: bool },
        Pages { repo: String }, Vault { root: PathBuf, folder: String },
        // Only a matching private pairing message can construct this proposal.
        #[serde(skip)] Qq { channel: qq::Channel },
    }
    pub(crate) enum Action {
        QqOptions { revision: String, options: QqOptions },
        QqWatch { revision: String, operation: String, value: String },
        Confirm { token: String }, Revoke { id: String }, DisableRss, DisablePages, DisableVault, DisableQq, RetryQq, Retry,
    }
}

records! {resource pub(super) struct Preview { token: String, when: Instant, original: Arc<Book>, next: Book, issue: Option<Issue> } }

impl Project {
    pub(super) fn preview(&self, proposal: Proposal) -> Result<Value> {
        let book = self.view().ok_or(UNAVAILABLE)?;
        let (mut next, mut issue) = ((*book).clone(), None);
        match proposal {
            Proposal::Preferences { preferences } => {
                preferences.validate()?;
                next.preferences = preferences;
            }
            Proposal::Rss => issue = Some(Issue::Basic),
            Proposal::ReaderLink { origin, selected } => {
                let origin = rss::Origin::parse(&origin)?;
                issue = Some(if selected { Issue::Selected(origin) } else { Issue::Link(origin) });
            }
            Proposal::Pages { repo } => {
                reject_if!(next.pages.is_some(), "请先关闭已有的 Pages 同步，再更换仓库或配对密钥。");
                next.pages = Some(pages::Channel::new(&next.key, repo)?);
            }
            Proposal::Vault { root, folder } => {
                next.vault = Some(Binding { target: vault::Target { root, folder }.authorize()?, generation: nonce() });
            }
            Proposal::Qq { channel } => {
                reject_if!(next.qq.is_some(), "请先解绑当前项目的 QQ 机器人。");
                next.qq = Some(channel);
            }
        }
        when!(issue.is_some() => next.rss.get_or_insert_with(rss::Feed::new));
        next.publish();
        let (token, alias) = (nonce(), &next.preferences.alias);
        let plan = std::cell::LazyCell::new(|| self.plan(&next, Utc::now()));
        let rss = next.rss.as_ref().map(|feed| {
            let has = |kind| feed.credentials.iter().any(|c| c.kind == kind);
            let (selected, private) = (issue.is_none() && has(Kind::Selected), format!("http://{}/feeds/private/••••", rss::ADDRESS));
            let path = match &issue {
                Some(Issue::Selected(origin)) => return plan.preview(origin.preview(), None),
                Some(Issue::Link(origin)) => origin.preview(),
                None if !has(Kind::Basic) && !has(Kind::Link) => return plan.preview(private, None),
                None if !has(Kind::Basic) => private,
                _ => format!("http://{}/feeds/{}", rss::ADDRESS, feed.id),
            };
            json!({"path":path, "count":feed.published.len(), "sample":next.feed_items(feed).next().map(rss::sample),
                "selectedCount":selected.then(|| plan.ready.len())})
        });
        let vault = next.vault.as_ref().map(|v| {
            let mut pending = next.unwritten(&v.target.id()).peekable();
            let sample = pending.peek().copied();
            let path = match sample {
                Some((i, _)) => v.target.directory(&next.key, i).join(vault::filename(i, i.revision)),
                None => v.target.root.join(&v.target.folder).join(&next.key),
            };
            json!({"path":path, "count":pending.count(), "sample":sample.map(|(i,last)|vault::markdown(alias,i,last))})
        });
        let response = json!({"token":token, "alias":alias, "rss":rss, "vault":vault,
            "pages":next.pages.as_ref().map(|channel| channel.preview(&plan)),
            "qq":next.qq.as_ref().map(|channel| channel.preview(&next)),
            "count":next.visible().count(), "learning":next.preferences.learning, "timezone":next.preferences.timezone});
        *self.preview.lock() = Some(Preview { token, when: Instant::now(), original: book, next, issue });
        Ok(response)
    }

    pub(super) fn apply(&self, action: Action) -> Result<Option<Issued>> {
        let _lock = self.writer.lock();
        let current = self.view().ok_or(UNAVAILABLE)?;
        let (mut next, mut issued) = (std::borrow::Cow::Borrowed(&*current), None);
        match action {
            Action::Confirm { token } => {
                let valid = |p: &Preview| p.when.elapsed() < Duration::from_secs(300) && p.original == current;
                let preview =
                    self.preview.lock().take_if(|p| p.token == token).filter(valid).ok_or("预览已过期或项目内容已更新，请重新预览。")?;
                next = std::borrow::Cow::Owned(preview.next);
                let issue = |kind| next.to_mut().rss.as_mut().ok_or(INVALID)?.issue(Utc::now(), kind);
                issued = preview.issue.map(issue).transpose()?;
            }
            Action::Revoke { id } => {
                let mut feed = next.to_mut().rss.take().ok_or("订阅已关闭。")?;
                let before = feed.credentials.len();
                feed.credentials.retain(|c| c.id != id);
                reject_if!(feed.credentials.len() == before, "找不到该凭证，请刷新后重试。");
                next.to_mut().rss = (!feed.credentials.is_empty()).then_some(feed);
            }
            Action::DisableRss => next.to_mut().rss = None,
            Action::DisablePages => next.to_mut().pages = None,
            Action::DisableVault => next.to_mut().vault = None,
            Action::DisableQq => {
                let book = next.to_mut();
                book.qq = None;
                book.qq_options = QqOptions::default();
                book.qq_receipt = None;
                book.qq_revision = None;
                book.qq_excerpts_target = None;
                book.qq_watches = Default::default();
                book.watch_editions();
            }
            Action::QqWatch { revision, operation, value } => {
                next.to_mut().edit_watch(self, &revision, &operation, &value)?;
            }
            Action::QqOptions { revision, options } => {
                let target = research::target(self);
                reject_if!(
                    current.qq.is_none() || revision != Self::options_revision(&current, &target),
                    "QQ 绑定、模型或选项已变更，请刷新后再试。"
                );
                reject_if!(!options.valid(), "请核对推送模式、时间和追问授权。");
                reject_if!(options.excerpts && target.is_none(), "请先配置模型，再授权发送项目片段。");
                let book = next.to_mut();
                book.qq_revision = Some(nonce());
                book.qq_excerpts_target = target.filter(|_| options.excerpts);
                book.qq_options = options;
                book.watch_editions();
                if book.qq_options.mode == "off" {
                    book.qq_receipt = None;
                } else if book.qq_receipt.is_none() {
                    book.qq_receipt = Some(qq::Receipt::baseline(book));
                }
            }
            Action::Retry | Action::RetryQq => {
                self.check_disk(current.file_hash)?;
                return Ok(None);
            }
        }
        if next.vault != current.vault || next.preferences != current.preferences {
            next.to_mut().vault_attempt = None;
        }
        self.save(next.into_owned())?;
        *self.simulation.lock() = None;
        Ok(issued)
    }
}

impl Briefings {
    pub(super) fn apply_channel(&self, project: &Arc<Project>, action: Action) -> Result<Option<Issued>> {
        // The same QQ bot must never answer one private message for two projects.
        let _guard = matches!(action, Action::Confirm { .. }).then(|| self.qq_grant.lock());
        if let Action::Confirm { token } = &action {
            let app = project
                .preview
                .lock()
                .as_ref()
                .filter(|p| &p.token == token && p.original.qq.is_none())
                .and_then(|p| p.next.qq.as_ref())
                .map(|c| c.app.clone());
            if let Some(app) = app {
                self.check_qq_owner(project, &app, true)?;
            }
        }
        let retry = matches!(action, Action::RetryQq | Action::QqOptions { .. });
        let issued = project.apply(action)?;
        if retry {
            project.bot.schedule(self, project, true);
        }
        Ok(issued)
    }
}

fn selected_project(window: &tauri::WebviewWindow, state: &App<'_>, key: &str) -> Result<Arc<Project>> {
    settings_only(window)?;
    reject_if!(!state.core.lock().projects.contains_key(key), "未找到项目。");
    state.briefings.project(key, state.data_dir.join("projects").join(key))
}

#[tauri::command]
pub(crate) async fn briefing_qq(window: tauri::WebviewWindow, state: App<'_>, key: String, action: qq::PairAction) -> Result<Value> {
    selected_project(&window, &state, &key)?.pair_qq(action).await
}

// Each project-scoped command has exactly the same authorization and thread boundary.
// Only the checked project and owned arguments travel to the worker.
macro_rules! project_commands {
    ($($cmd:ident($p:ident, $service:ident $(, $arg:ident: $ty:ty)*) -> $result:ty $body:block)+) => {$(
        #[tauri::command]
        pub(crate) async fn $cmd(window: tauri::WebviewWindow, state: App<'_>, key: String, $($arg: $ty,)*) -> Result<$result> {
            let $p = selected_project(&window, &state, &key)?;
            let $service = state.briefings.clone();
            spawn_blocking(move || $body).await.map_err(|_| UNAVAILABLE)?
        }
    )+};
}

project_commands! {
    briefing_view(p, service) -> Value {
        if p.view().is_none() {
            p.refresh()?;
            service.sync_channels(&p);
        }
        let listening = service.listener.lock().is_some();
        p.status(listening)
    }

    briefing_preview(p, _service, proposal: Proposal) -> Value { p.preview(proposal) }

    briefing_pair(p, _service) -> Value {
        let _lock = p.writer.lock();
        let book = p.view().ok_or(UNAVAILABLE)?;
        p.check_disk(book.file_hash)?;
        Ok(json!(book.pages.as_ref().ok_or("请先开启 Pages 同步。")?.pair(&book.key)?))
    }

    briefing_apply(p, service, action: Action) -> Value {
        let issued = service.apply_channel(&p, action)?;
        service.sync_channels(&p);
        Ok(issued.map(|value| json!(value)).unwrap_or_else(|| json!({"password":null,"link":null})))
    }

    briefing_query(p, _service, command: Option<String>) -> Option<String> {
        let mut simulation = p.simulation.lock();
        let Some(command) = command else {
            *simulation = None;
            return Ok(None);
        };
        let identity = qq::Identity::desktop();
        let session = simulation.get_or_insert_with(|| qq::Session::confirm(&p.key, identity.clone()).unwrap());
        let book = p.view().ok_or(UNAVAILABLE)?;
        Ok(session.reply(&identity, &book, &command, Utc::now()))
    }
}
