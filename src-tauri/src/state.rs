//! 全局状态中心:所有数据都经由此处串行化访问,并负责持久化路径分发。
//!
//! 数据目录布局(KVBA 所有用户数据):
//! ```text
//! <dataDir>/
//! ├─ .kvba-writer.lock   仅作文件锁锚点，进程退出由操作系统解锁
//! ├─ settings.json        设置(非机密)
//! ├─ secrets.enc          密钥(AES-256-GCM 加密,密钥由 HKDF(机器指纹,salt) 派生)
//! ├─ queue.json           待答队列
//! ├─ history.json         已归档卡片
//! ├─ .kvba-resolution.json 发卡、回答或静默中断时用于幂等恢复的短期记录
//! ├─ cooldown.json        主题冷却矩阵
//! ├─ budget.json          当日 LLM 调用预算快照
//! ├─ stats.json           运行统计(当日 + 历史累计)
//! ├─ batch.json           攒批缓冲(预算耗尽时暂存的门控通过项)
//! ├─ decision-log.jsonl   门控决策日志(内存 200 条,磁盘最多 400 条且至多 8 MiB)
//! ├─ endpoint.json        本地 HTTP 端点信息(端口 + 握手 token)
//! └─ projects/<sha256(path)[..16]>/
//!    ├─ events.log        归一化事件滚动日志(JSONL,最近 200 条且至多 8 MiB)
//!    ├─ facts.json        项目全局记忆(≤50KB)
//!    ├─ cognition.json    工作单元、洞察和项目接手记录的原子快照
//!    └─ briefings.json    简报、独立授权与投递记录
//! ```
//!
//! `work-units.json` / `insights.json` 仅作为 v0.2.0 迁移输入保留，不再写入。

use crate::prelude::*;
use crate::queue::restore_cards;
mod batch;
pub(crate) use batch::save_batch;
pub(crate) mod lease;
#[cfg(test)]
pub(crate) mod process_tests;

pub type App<'a> = tauri::State<'a, Arc<AppState>>;

/// 项目路径归一化。
/// 不同适配器(甚至同一适配器的不同会话)会给出 `C:\repo\app`、`c:/repo/app/` 等
/// 多种写法;不归一就会让**同一个项目裂成两个记忆目录**,事件窗口与 facts 互相
/// 看不见 —— 表现为"记忆总是空的、facts 永远生成不出来"。
pub fn normalize_project_path(p: &str) -> String {
    let path = p.trim();
    let mut parts = path.split(['/', '\\']).filter(|s| !s.is_empty());
    let mut s = if path.starts_with(['/', '\\']) { "/".to_owned() } else { String::new() };
    s.push_str(&parts.join("/"));
    #[cfg(windows)]
    s.make_ascii_lowercase();
    s
}

/// 项目键:由**归一化后**的项目路径计算(sha256 前缀),作为事件/记忆隔离的 key
pub fn project_key(project_path: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(normalize_project_path(project_path)))[..16].to_string()
}

/// 对话窗口条数(仅用于「下一轮优化提示词」的上下文,零 LLM 成本)
pub const DIALOG_WINDOW: usize = 3;
/// 单条对话原始 JSON 的字符上限
pub const DIALOG_MAX_CHARS: usize = 3000;

records! { runtime
/// 单项目活数据:滚动事件窗口 + 记忆 + 对话窗口
pub struct ProjectLive {
    /// Rolling mirror of events.log. The opener bypass applies once per session.
    pub events: VecDeque<NormalizedEvent>, pub opener_session: Option<String>,
    pub(crate) receipts: VecDeque<crate::events::recovery::Receipt>,
    pub(crate) event_file: crate::events::recovery::Journal,
    pub facts: Option<Facts>, pub(crate) memory: crate::memory::Refresh,
    pub work_units: VecDeque<WorkUnit>, pub insights: VecDeque<Insight>,
    pub(crate) project: ProjectState,
    pub(crate) writer: crate::project_state::storage::Writer,
    pub(crate) persisted_id: Option<String>, pub(crate) unsaved: bool,
    pub(crate) displayed: VecDeque<crate::project_state::timeline::Checkpoint>,
    pub(crate) openings: BTreeMap<String,review::Opening>,
    /// Preserve completion order within a project. Other projects run independently.
    pub(crate) completion: Option<tokio::sync::oneshot::Receiver<()>>,
} }

// 每日 LLM 预算快照
records! { defaults DailyBudget {date: String = local_date(), used: u64, #[serde(default)] rejected: u64} }

queries! {
    /// 今日日期(本地时区 yyyy-mm-dd)
    pub local_date() -> String = chrono::Local::now().format("%Y-%m-%d").to_string();
    /// 时间戳(秒)
    pub now_ts() -> i64 = Utc::now().timestamp();
}

pub use crate::agent::EndpointInfo;

records! { derive(Debug)
    /// 已通过 G1 到 G6 的上下文快照。G7 预算耗尽时暂存，额度恢复后由维护任务补发。
    pub struct BatchItem { pub pass: GatePass, pub project_path: String, pub ref_event_id: String, pub created_at: i64, }
}

records! { runtime
/// 可串行访问的核心状态
pub struct Core {
    pub settings: Settings,
    /// Project keyed by its normalized path. Activity and Codex sessions are transient.
    pub projects: HashMap<String, ProjectLive>, pub active_project: Option<String>,
    pub(crate) codex: crate::codex::Activity, pub(crate) codex_pending: usize, pub capsule_state: String,
    pub(crate) connection: crate::codex::Connection,
    pub(crate) codex_leave: crate::codex::leave::Guard,
    pub queue: VecDeque<Card>, pub history: Vec<Card>, pub last_card_at: Option<i64>,
    pub(crate) card_files: queue::CardFiles,
    pub cooldowns: CooldownMap, pub stats: Stats,
    /// Rolling gate history and deferred work have separate commit points.
    pub decision_log: VecDeque<crate::gate::DecisionEntry>, pub pending_batch: VecDeque<BatchItem>,
    pub(crate) batch: batch::File,
    pub budget: DailyBudget, pub budget_toast_shown: bool, pub(crate) budget_write_failed: bool,
    /// Accepted events distinguish a quiet session from a broken adapter.
    pub last_event_in: Option<i64>, pub events_ingested: u64,
    /// A bridge and a watcher can report the same activity under different event IDs.
    pub recent_event_fp: VecDeque<(i64, String)>,
} }

// A single column list owns the flat keys on disk, rollover arithmetic,
// and both rows on the settings page. Old snapshots lack origin counts.
macro_rules! metrics {
    ($($day:ident => $total:ident $( [$default:meta] )?),+ ;
     |$core:ident, $last:ident| { $($vis:vis $field:ident: $ty:ty = $value:expr,)+ }) => {
        records! { derive(Debug, Default) pub struct Stats {
            pub date: String, $($(#[$default])? pub $day: u64, $(#[$default])? pub $total: u64,)+
        } }
        records! { view
            pub struct StatsTotals { $(pub $day: u64,)+ pub answer_rate: f64 }
            pub struct StatsInfo {
                $($vis $field: $ty,)+ $(pub $day: u64,)+
                pub today_answer_rate: f64, pub total: StatsTotals,
            }
        }

        impl Stats {
            pub fn today() -> Self { Self { date: local_date(), ..Default::default() } }

            pub fn roll_to_today(&mut self) -> bool {
                let date = local_date();
                if self.date == date { return false; }
                *self = Self { date, $($total: self.$total.saturating_add(self.$day),)+ ..Default::default() };
                true
            }
        }

        impl Core {
            fn stats_info(&$core) -> StatsInfo {
                let (s, $last) = (&$core.stats, $core.active().and_then(|p| p.events.back()));
                // Persisted totals contain only closed days. Add today's
                // counters in the view without changing the rollover data.
                let mut total = StatsTotals { $($day: s.$total.saturating_add(s.$day),)+ answer_rate: 0.0 };
                total.answer_rate = answer_rate(total.answers, total.cards_created);
                StatsInfo { $($field: $value,)+ $($day: s.$day,)+ today_answer_rate: answer_rate(s.answers, s.cards_created), total }
            }
        }
    }
}

metrics! {
    cards_created => total_cards_created, answers => total_answers, unsatisfied => total_unsatisfied,
    cards_llm => total_cards_llm [serde(default)], cards_template => total_cards_template [serde(default)],
    cards_evidence => total_cards_evidence [serde(default)];
    |self, last| {
        pub(crate) codex: crate::codex::Activity = self.codex.clone(),
        pub codex_project: Option<String> = self.settings.codex_project.clone(),
        pub codex_all_sessions: bool = self.settings.codex_all_sessions,
        pub codex_show_names: bool = self.settings.codex_show_names,
        pub codex_check: Option<&'static str> = crate::codex::last_check(self),
        pub codex_pending: usize = self.codex_pending,
        pub paused: bool = self.settings.paused,
        pub last_agent: Option<String> = last.map(|ev| crate::events::agent_family(&ev.emitter).to_owned()),
        pub last_event_in: Option<i64> = self.last_event_in,
        pub events_ingested: u64 = self.events_ingested,
        pub active_project: String = last.map(|e| e.project_path.clone()).unwrap_or_default(),
        pub capsule_state: String = self.capsule_state.clone(),
        pub batched: usize = self.pending_batch.len(),
        pub card_warning: Option<&'static str> = self.card_files.warning(),
    }
}

impl Core {
    queries! {
        pub(crate) active(&self) -> Option<&ProjectLive> = self.projects.get(self.active_project.as_ref()?);
        pub empty(settings: Settings) -> Self =
            Self { settings, stats: Stats::today(), capsule_state: "idle".into(), ..Default::default() };
    }

    pub fn project_live(&mut self, path: &str) -> &mut ProjectLive {
        self.projects.entry(project_key(path)).or_default()
    }
}

/// 全局应用状态(Tauri manage 的是一份 Arc,供命令与 HTTP 任务共享)
pub struct AppState {
    pub(crate) briefings: Arc<crate::briefing::Briefings>,
    /// Serializes a complete adapter poll with departure decisions. Acquire
    /// before core, never wait for it on the window event loop.
    pub(crate) codex_poll: tokio::sync::Mutex<()>,
    pub core: Mutex<Core>,
    pub(crate) key_writer: Mutex<()>,
    pub(crate) settings_revision: Mutex<crate::settings::Revision>,
    pub data_dir: PathBuf,
    pub app: AppHandle,
    /// 本次进程的真实端点:HTTP 服务绑定成功后写一次,此前为空
    pub endpoint: std::sync::OnceLock<EndpointInfo>,
    /// 权威快照损坏或旧文件不完整时保护原件。仅恢复到内存，避免写入
    /// 一份空缺的快照后，下次启动再也读不到修复后的旧文件。
    pub(crate) cognition_blocked: HashSet<String>,
    // Also held by any detached task that may outlive its parent future.
    pub(crate) lease: Arc<lease::Writer>,
}

impl AppState {
    pub(crate) fn notify(&self, title: &str, body: &str) {
        use tauri_plugin_notification::NotificationExt;
        let _ = self.app.notification().builder().title(title).body(body).show();
    }

    pub fn init(app: &AppHandle) -> anyhow::Result<Arc<Self>> {
        Self::init_in(app, app.path().app_data_dir()?)
    }

    pub(crate) fn init_in(app: &AppHandle, data_dir: PathBuf) -> anyhow::Result<Arc<Self>> {
        let (data_dir, lease) = lease::acquire(&data_dir)?;
        let (settings, revision) = crate::settings::load_versioned(&data_dir)?;
        let (core, cognition_blocked) = load_with_settings(&data_dir, settings)?;
        lease.verify_root()?;
        let briefings = Arc::new(crate::briefing::Briefings::with_lease(lease.clone()));
        let (app, core, endpoint) = (app.clone(), Mutex::new(core), Default::default());
        let settings_revision = Mutex::new(revision);
        let codex_poll = tokio::sync::Mutex::new(());
        let state = Arc::new(Self {
            app,
            data_dir,
            core,
            cognition_blocked,
            endpoint,
            briefings,
            lease,
            settings_revision,
            key_writer: Mutex::new(()),
            codex_poll,
        });
        state.briefings.attach(&state);
        Ok(state)
    }

    queries! { pub project_dir(&self, path: &str) -> PathBuf = self.data_dir.join("projects").join(project_key(path)); }

    pub(crate) fn profile(&self) -> Result<&Path, &'static str> {
        self.lease.verify_root().map_err(|_| lease::UNAVAILABLE)?;
        Ok(&self.data_dir)
    }

    pub fn ensure_project_dir(&self, project_path: &str) -> io::Result<PathBuf> {
        self.lease.verify_root()?;
        lease::project_directory(&self.data_dir, &project_key(project_path))
    }
}

/// 引擎向窗口广播事件的统一入口(保持事件名集中管理)
pub fn emit(app: &AppHandle, event: &str, payload: &impl Serialize) {
    app.emit(event, payload).unwrap_or_else(|error| log::warn!("窗口事件 {event} 发送失败，{error}"));
}

pub(crate) fn push_recent<T>(list: &mut VecDeque<T>, item: T, keep: usize) {
    list.push_back(item);
    list.drain(..list.len().saturating_sub(keep));
}

pub(crate) const LOG_BYTES: usize = 8 * 1024 * 1024;

// Read one extra byte to distinguish a complete first line at the exact
// limit from the tail of a truncated event or gate decision.
fn complete_rows(bytes: &[u8]) -> &[u8] {
    if bytes.len() <= LOG_BYTES {
        return bytes;
    }
    let tail = &bytes[bytes.len() - LOG_BYTES - 1..];
    tail.iter().position(|&b| b == b'\n').map_or(&[], |n| &tail[n + 1..])
}

pub(crate) fn log_tail(path: &Path) -> io::Result<Vec<u8>> {
    use cap_fs_ext::{FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
    use std::io::{Read, Seek, SeekFrom};
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let parent = project::open(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    let mut file = parent.open_with(name, cap_std::fs::OpenOptions::new().read(true).follow(FollowSymlinks::No))?;
    let info = file.metadata()?;
    reject_if!(!info.is_file() || info.nlink() != 1, io::ErrorKind::InvalidData.into());
    let len = info.len();
    let start = len.saturating_sub(LOG_BYTES as u64 + 1);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = vec![0; (len - start) as usize];
    file.read_exact(&mut bytes)?;
    let skip = bytes.len() - complete_rows(&bytes).len();
    bytes.drain(..skip);
    Ok(bytes)
}

fn write_log<T: Serialize>(path: &Path, log: &VecDeque<T>) -> anyhow::Result<()> {
    let mut bytes = Vec::new();
    for value in log {
        serde_json::to_writer(&mut bytes, value)?;
        bytes.push(b'\n');
    }
    let rows = complete_rows(&bytes);
    anyhow::ensure!(log.is_empty() || !rows.is_empty(), "单条决策记录超过日志上限");
    store::write_atomic(path, rows).map_err(Into::into)
}

pub(crate) fn append_log<T: Serialize>(path: &Path, log: &VecDeque<T>, limit: usize) -> anyhow::Result<()> {
    let Some(value) = log.back() else { return Ok(()) };
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    anyhow::ensure!(bytes.len() <= LOG_BYTES, "单条决策记录超过日志上限");
    // Appending in place can leave a valid but truncated JSON value on a
    // forced exit. Keep the longer disk window until the normal compaction.
    let mut prior = match log_tail(path) {
        Ok(prior) => prior,
        Err(e) if e.kind() == io::ErrorKind::NotFound && fs::symlink_metadata(path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) => {
            Vec::new()
        }
        Err(e) => return Err(e.into()),
    };
    if prior.len() <= LOG_BYTES - bytes.len()
        && (prior.is_empty() || prior.ends_with(b"\n"))
        && prior.iter().filter(|&&c| c == b'\n').count() < limit
    {
        prior.extend_from_slice(&bytes);
        return store::write_atomic(path, &prior).map_err(Into::into);
    }
    // An interrupted line must never be joined to the next JSON value.
    write_log(path, log)
}

// Optional UI caches may be missing. Cognition has its own checked loader below.
#[cfg(test)]
pub(crate) fn read_json<T: serde::de::DeserializeOwned>(path: impl AsRef<Path>) -> Option<T> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

pub(crate) fn write_json(path: impl AsRef<Path>, data: &impl Serialize) -> anyhow::Result<()> {
    store::write_atomic(path.as_ref(), &serde_json::to_vec(data)?).map_err(Into::into)
}

fn recent<T: serde::de::DeserializeOwned>(path: PathBuf, limit: usize) -> VecDeque<T> {
    let bytes = log_tail(&path).unwrap_or_else(|e| {
        when!(e.kind() != io::ErrorKind::NotFound => log::warn!("决策日志读取失败，{:?}", e.kind()));
        Vec::new()
    });
    let (mut dropped, mut records) = (0, VecDeque::new());
    for line in bytes.strip_suffix(b"\n").unwrap_or(&bytes).rsplit(|&b| b == b'\n') {
        if records.len() == limit || bytes.is_empty() {
            break;
        }
        match serde_json::from_slice(line) {
            Ok(value) => records.push_front(value),
            Err(_) => dropped += 1,
        }
    }
    when!(dropped > 0 => log::warn!("决策日志有 {dropped} 条记录无法解析，已跳过"));
    records
}

enum Recovery {
    Persisted,
    Retry,
    Incomplete,
}

fn load_cognition(dir: &Path, key: &str) -> Result<Option<(store::CognitionSnapshot, Recovery)>, store::CognitionStoreError> {
    if let Some(snapshot) = store::restore(dir, key)? {
        return Ok(Some((snapshot, Recovery::Persisted)));
    }
    let Some(legacy) = store::load_legacy(dir)? else { return Ok(None) };
    legacy.validate(dir, key)?;
    Ok(Some(migrate_legacy(dir, key, legacy)))
}

fn migrate_legacy(dir: &Path, key: &str, legacy: store::LegacyArtifacts) -> (store::CognitionSnapshot, Recovery) {
    let (complete, snapshot) = (legacy.is_complete(), legacy.into_snapshot(key.to_owned()));
    let recovery = match complete.then(|| store::save_under_lease(dir, key, &snapshot, None)) {
        Some(Ok(path)) => {
            log::info!("已迁移 WorkUnit/Insight 到原子快照，{}", path.display());
            Recovery::Persisted
        }
        Some(Err(e @ store::CognitionStoreError::Durability { .. })) => {
            log::error!("项目 {key} 已迁移，断电后是否保留尚未确认。{e}");
            Recovery::Persisted
        }
        Some(Err(e)) => {
            log::error!("项目 {key} 迁移失败，已保留旧文件。{e}");
            Recovery::Retry
        }
        None => {
            // A later save would make the missing half invisible at next startup.
            log::warn!("项目 {key} 旧认知文件不完整，仅在内存中恢复有效部分。请补齐旧文件后重启。");
            Recovery::Incomplete
        }
    };
    (snapshot, recovery)
}

#[cfg(test)]
pub(crate) fn load_persisted(dir: &Path) -> anyhow::Result<(Core, HashSet<String>)> {
    load_with_settings(dir, crate::settings::load_settings(dir)?)
}

fn load_with_settings(dir: &Path, settings: Settings) -> anyhow::Result<(Core, HashSet<String>)> {
    use crate::events::recovery;
    use anyhow::Context;

    crate::queue::recover_resolution(dir)?;
    let (mut blocked, mut core) = (HashSet::new(), Core::empty(settings));
    let now = now_ts();
    let (delivered, withheld) = restore_cards(&mut core, dir, now);
    if let Err(error) = llm::budget::refresh(&mut core, dir) {
        log::warn!("{error}");
    }
    core.stats.roll_to_today();
    batch::restore(dir, &mut core, now, delivered, withheld)?;
    core.decision_log = recent(dir.join("decision-log.jsonl"), crate::gate::DECISION_LOG_KEEP);
    // A failed listing must not look like a first launch. Check every project
    // directory before migrating any legacy data, including errors mid-listing.
    let projects = dir.join("projects");
    let listing_error = || format!("无法读取项目数据目录 {}", projects.display());
    match lease::check_directory(&projects) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((core, blocked)),
        Err(e) => return Err(e).with_context(listing_error),
    }
    let entries = fs::read_dir(&projects).with_context(listing_error)?;
    let mut folders = Vec::new();
    for entry in entries {
        let entry = entry.with_context(listing_error)?;
        let (path, key) = (entry.path(), entry.file_name().to_string_lossy().into_owned());
        if key.len() != 16 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
            log::warn!("忽略无法识别的项目数据目录 {}", path.display());
            continue;
        }
        lease::check_directory(&path).with_context(|| format!("无法检查项目数据目录 {}", path.display()))?;
        folders.push((path, key));
    }
    let (mut newest_event, mut newest_cognition) = (None, None);
    for (path, key) in folders {
        let newest = |slot: &mut Option<(i64, String)>, ts| {
            when!(slot.as_ref().is_none_or(|(t, _)| ts > *t) => *slot = Some((ts, key.clone())));
        };
        let mut live = ProjectLive { facts: crate::memory::load_facts(&path), ..Default::default() };
        recovery::read(&path.join("events.log"), &key, &mut live);
        if let Some(last) = live.events.back() {
            newest(&mut newest_event, last.ts);
        }
        let snapshot = load_cognition(&path, &key).unwrap_or_else(|error| {
            log::error!("项目 {key} 的认知文件无法恢复，禁止覆盖。{error}");
            blocked.insert(key.clone());
            None
        });
        if let Some((s, recovery)) = snapshot {
            newest(&mut newest_cognition, s.saved_at);
            match recovery {
                Recovery::Persisted => live.persisted_id = Some(s.snapshot_id.clone()),
                Recovery::Retry => live.unsaved = true,
                Recovery::Incomplete => {
                    live.unsaved = true;
                    blocked.insert(key.clone());
                }
            }
            live.restore_snapshot(s);
        } else if live.events.is_empty() && live.facts.is_none() {
            continue;
        }
        if !blocked.contains(&key) {
            recovery::resume(&mut live, &path, &key);
        }
        core.projects.insert(key, live);
    }
    crate::memory::restore_answers(&mut core);
    core.active_project = select_active_project(newest_event, newest_cognition);
    Ok((core, blocked))
}

impl ProjectLive {
    pub(crate) fn restore_snapshot(&mut self, mut s: store::CognitionSnapshot) {
        s.work_units.sort_by_key(|u| (u.end_at, u.start_at));
        self.project = s.project;
        let excess = s.work_units.len().saturating_sub(workunit::WORKUNIT_KEEP);
        for unit in &s.work_units[..excess] {
            self.project.retire(unit);
        }
        self.work_units = s.work_units.into_iter().skip(excess).collect();
        if !self.unsaved {
            crate::events::recovery::forget_committed(self);
        }
        let excess = s.insights.len().saturating_sub(insight::INSIGHT_KEEP);
        self.insights = s.insights.into_iter().skip(excess).collect();
    }
}

fn select_active_project(event: Option<(i64, String)>, saved: Option<(i64, String)>) -> Option<String> {
    // 事件代表用户当前正在工作的项目；只有完全没有可用事件时，才退回到
    // 最近保存的认知快照，让 cognition-only 项目仍可由列表命令访问。
    event.or(saved).map(|(_, key)| key)
}

/// 持有核心锁时保存当前状态。
pub(crate) fn save_core_locked(dir: &Path, core: &mut Core) {
    let _ = crate::queue::persist_queue(core, dir);
    save_auxiliary(dir, core);
}

pub(crate) fn save_auxiliary(dir: &Path, core: &mut Core) {
    // Only a decision can append/compact its log. A sweep must not replace
    // an unreadable or just repaired log with an empty in-memory window.
    crate::queue::save_metrics(dir, core);
    let _ = save_batch(dir, core);
}

// 历史卡片列表(设置面板「历史」Tab)
state_command!(history_list -> Vec<Card>, |state| queue::present_history(&state.core.lock()));

// Only the running process can report an endpoint. The previous one may be on disk.
state_command!(endpoint_info -> EndpointInfo, |state| state.endpoint.get().cloned().unwrap_or_default());

// 活动项目的记忆(设置面板展示)
state_command!(facts_get -> Option<Facts>, |state| state.core.lock().active()?.facts.clone());

queries! {
    /// 回答率，发卡数为零时记零。
    answer_rate(answers: u64, cards: u64) -> f64 = if cards == 0 { 0.0 } else { answers as f64 * 100.0 / cards as f64 };
}

// 运行统计(设置面板诊断:适配器是否在打通 + §1.5 成功度量本地埋点)
state_command!(stats_info -> StatsInfo, |state| {
    let mut core = state.core.lock();
    if core.stats.roll_to_today() && let Ok(dir) = state.profile() {
        crate::queue::save_metrics(dir, &mut core);
    }
    core.stats_info()
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_metrics_roll_once_and_keep_the_old_flat_wire_keys() {
        let mut core = Core {
            codex_pending: 2,
            stats: Stats {
                date: "old".into(),
                cards_created: 10,
                answers: 8,
                unsatisfied: 3,
                cards_llm: 4,
                cards_template: 1,
                cards_evidence: 5,
                ..Default::default()
            },
            ..Core::default()
        };
        let today = serde_json::to_value(core.stats_info()).unwrap();
        assert_eq!(today["todayAnswerRate"], 80.0);
        assert_eq!(today["total"]["answerRate"], 80.0);
        assert!(core.stats.roll_to_today());
        assert!(!core.stats.roll_to_today());
        let rolled = serde_json::to_value(core.stats_info()).unwrap();
        let on_disk = serde_json::to_value(&core.stats).unwrap();
        assert_eq!(rolled["codexPending"], 2);
        assert!(on_disk.get("codexPending").is_none());
        assert_eq!(rolled["total"]["answerRate"], 80.0);
        for key in ["cardsCreated", "answers", "unsatisfied", "cardsLlm", "cardsTemplate", "cardsEvidence"] {
            assert_eq!(rolled[key], 0);
            assert_eq!(today["total"][key], today[key]);
            assert_eq!(rolled["total"][key], today[key]);
            let disk_key = format!("total{}{}", key[..1].to_ascii_uppercase(), &key[1..]);
            assert_eq!(on_disk[disk_key], today[key]);
        }
    }

    #[test]
    fn cumulative_stats_include_today_once_without_averaging_daily_rates() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let stats = Stats {
            cards_created: 4,
            answers: 3,
            cards_llm: 1,
            cards_evidence: 3,
            total_cards_created: 6,
            total_answers: 2,
            total_cards_llm: 2,
            total_cards_template: 4,
            ..Stats::today()
        };
        write_json(dir.join("stats.json"), &stats).unwrap();
        for _ in 0..3 {
            let (mut core, _) = load_persisted(dir).unwrap();
            let info = core.stats_info();
            assert_eq!((info.cards_created, info.answers, info.today_answer_rate), (4, 3, 75.0));
            let total = info.total;
            assert_eq!((total.cards_created, total.answers, total.answer_rate), (10, 5, 50.0));
            assert_eq!((total.cards_llm, total.cards_evidence, total.cards_template), (3, 3, 4));
            save_core_locked(dir, &mut core);
            let saved: Stats = read_json(dir.join("stats.json")).unwrap();
            assert_eq!((saved.total_cards_created, saved.total_answers), (6, 2));
        }
    }

    #[test]
    fn project_key_unifies_path_spellings() {
        // 同一目录的不同写法必须落到同一个键,否则记忆会裂成两个项目
        assert_eq!(project_key(r"C:\repo\app"), project_key("C:/repo/app"), "分隔符差异必须归一");
        assert_eq!(project_key(r"C:\repo\app"), project_key(r"C:\repo\app\"), "尾部斜杠必须归一");
        assert_eq!(project_key(r"C:\repo\app"), project_key("C:\\\\repo//app"), "重复分隔符必须归一");
        #[cfg(windows)]
        assert_eq!(project_key(r"C:\repo\app"), project_key(r"c:/REPO/app"), "Windows 路径大小写不敏感");
    }

    #[test]
    fn normalization_preserves_root_and_uses_windows_ascii_rules_only() {
        for path in ["/", "\\", "///", "/\\", "  \\\\  "] {
            assert_eq!(normalize_project_path(path), "/");
        }
        let old = |p: &str| {
            let mut s = p.trim().replace('\\', "/");
            while s.contains("//") {
                s = s.replace("//", "/");
            }
            while s.len() > 1 && s.ends_with('/') {
                s.pop();
            }
            if cfg!(windows) { s.to_ascii_lowercase() } else { s }
        };
        for path in ["", "C:\\", "C:/ /demo", "//share//ROOT", " /\\\\示例/A/Ö ", " .\\..\\path"] {
            assert_eq!(normalize_project_path(path), old(path));
        }
    }

    #[test]
    fn startup_distinguishes_a_missing_projects_folder_from_a_broken_one() {
        let dir = tempfile::tempdir().unwrap();
        let projects = dir.path().join("projects");
        let (core, blocked) = load_persisted(dir.path()).unwrap();
        assert!(core.projects.is_empty() && blocked.is_empty());
        assert!(!projects.exists());
        fs::write(&projects, b"preserve this file").unwrap();
        assert!(load_persisted(dir.path()).is_err());
        assert_eq!(fs::read(&projects).unwrap(), b"preserve this file");
    }

    #[test]
    fn startup_checks_project_folders_before_migrating_any_legacy_pair() {
        let dir = tempfile::tempdir().unwrap();
        let projects = dir.path().join("projects");
        let valid = projects.join(project_key("legacy"));
        fs::create_dir_all(&valid).unwrap();
        for file in [store::LEGACY_WORK_UNITS_FILE, store::LEGACY_INSIGHTS_FILE] {
            fs::write(valid.join(file), b"[]").unwrap();
        }
        let unexpected = projects.join("unrelated.txt");
        fs::write(&unexpected, b"unrelated").unwrap();
        let invalid = projects.join(project_key("broken"));
        fs::write(&invalid, b"not a project folder").unwrap();
        assert!(load_persisted(dir.path()).is_err());
        assert!(!valid.join(store::COGNITION_FILE).exists());
        assert_eq!(fs::read(&invalid).unwrap(), b"not a project folder");
        fs::rename(&invalid, projects.join("moved-aside.txt")).unwrap();
        let (core, blocked) = load_persisted(dir.path()).unwrap();
        assert!(blocked.is_empty());
        assert!(core.projects.contains_key(&project_key("legacy")));
        assert_eq!(fs::read(unexpected).unwrap(), b"unrelated");
    }

    #[test]
    fn reload_isolates_corrupt_snapshots_before_serving_any_events() {
        use std::fs;
        let dir = tempfile::tempdir().unwrap();
        let folders = dir.path().join("projects");
        let (broken, migrated, partial) = (project_key("broken"), project_key("legacy"), project_key("partial"));
        for key in [&broken, &migrated, &partial] {
            fs::create_dir_all(folders.join(key)).unwrap();
            fs::write(folders.join(key).join(store::LEGACY_WORK_UNITS_FILE), "[]").unwrap();
        }
        for key in [&broken, &migrated] {
            fs::write(folders.join(key).join(store::LEGACY_INSIGHTS_FILE), "[]").unwrap();
        }
        let bad = folders.join(&broken).join(store::COGNITION_FILE);
        fs::write(&bad, "{truncated").unwrap();
        for _ in 0..2 {
            let (core, blocked) = load_persisted(dir.path()).unwrap();
            assert_eq!(blocked, HashSet::from([broken.clone(), partial.clone()]));
            assert_eq!(fs::read_to_string(&bad).unwrap(), "{truncated");
            let saved = store::load(&folders.join(&migrated), &migrated).unwrap().unwrap();
            assert_eq!(core.projects[&migrated].persisted_id.as_ref(), Some(&saved.snapshot_id));
            assert!(!core.projects[&migrated].unsaved);
            assert!(store::load(&folders.join(&partial), &partial).unwrap().is_none());
            assert!(core.projects[&partial].persisted_id.is_none());
            assert!(core.projects[&partial].unsaved);
            assert_eq!(fs::read(folders.join(&partial).join(store::LEGACY_WORK_UNITS_FILE)).unwrap(), b"[]");
        }
        fs::write(folders.join(&partial).join(store::LEGACY_INSIGHTS_FILE), "[]").unwrap();
        let (core, blocked) = load_persisted(dir.path()).unwrap();
        assert_eq!(blocked, HashSet::from([broken]));
        assert!(!core.projects[&partial].unsaved);
        let saved = store::load(&folders.join(&partial), &partial).unwrap().unwrap();
        assert_eq!(core.projects[&partial].persisted_id.as_ref(), Some(&saved.snapshot_id));
    }

    #[test]
    fn startup_only_records_the_id_of_a_verified_migration_and_respects_a_future_schema() {
        let dir = tempfile::tempdir().unwrap();
        let (old, future) = (project_key("version-2"), project_key("future"));
        let folders = dir.path().join("projects");
        let write = |key: &str, version: u32| {
            let path = folders.join(key);
            std::fs::create_dir_all(&path).unwrap();
            let mut data = serde_json::to_value(store::CognitionSnapshot::new(key, vec![], vec![])).unwrap();
            data["schemaVersion"] = json!(version);
            data["project"].as_object_mut().unwrap().remove("timeline");
            let bytes = serde_json::to_vec(&data).unwrap();
            std::fs::write(path.join(store::COGNITION_FILE), &bytes).unwrap();
            bytes
        };
        let v2 = write(&old, 2);
        let newer = write(&future, store::COGNITION_SCHEMA_VERSION + 1);
        let backup = folders.join(&old).join(format!("cognition.v2-{}.json", short_id(&v2, 16)));
        std::fs::write(&backup, b"bad backup").unwrap();
        let (core, blocked) = load_persisted(dir.path()).unwrap();
        assert_eq!(blocked, HashSet::from([old.clone(), future.clone()]));
        assert!(!core.projects.contains_key(&old));
        assert_eq!(std::fs::read(folders.join(&old).join(store::COGNITION_FILE)).unwrap(), v2);
        std::fs::write(&backup, &v2).unwrap();
        let (core, blocked) = load_persisted(dir.path()).unwrap();
        assert_eq!(blocked, HashSet::from([future.clone()]));
        assert_eq!(std::fs::read(folders.join(&future).join(store::COGNITION_FILE)).unwrap(), newer);
        assert!(!core.projects[&old].unsaved);
        let saved = store::load(&folders.join(&old), &old).unwrap().unwrap();
        assert_eq!(core.projects[&old].persisted_id.as_ref(), Some(&saved.snapshot_id));
        assert_eq!(std::fs::read(backup).unwrap(), v2);
    }

    #[test]
    fn legacy_import_cannot_replace_a_snapshot_created_after_the_initial_read() {
        let dir = tempfile::tempdir().unwrap();
        let key = project_key("created-during-import");
        for file in [store::LEGACY_WORK_UNITS_FILE, store::LEGACY_INSIGHTS_FILE] {
            std::fs::write(dir.path().join(file), "[]").unwrap();
        }
        let legacy = store::load_legacy(dir.path()).unwrap().unwrap();
        let recent = store::CognitionSnapshot::new(&key, vec![], vec![]);
        store::save_if_current(dir.path(), &key, &recent, None).unwrap();
        let (in_memory, status) = migrate_legacy(dir.path(), &key, legacy);
        assert!(matches!(status, Recovery::Retry));
        assert_ne!(in_memory.snapshot_id, recent.snapshot_id);
        assert_eq!(store::load(dir.path(), &key).unwrap(), Some(recent));
    }

    #[test]
    fn project_key_keeps_different_projects_apart() {
        assert_ne!(project_key(r"C:\repo\app"), project_key(r"C:\repo\other"));
        assert_eq!(normalize_project_path(""), "");
    }

    #[test]
    fn log_rollover_rejects_shared_files() {
        let tmp = tempfile::tempdir().unwrap();
        let original = tmp.path().join("external");
        let log = tmp.path().join("decision-log.jsonl");
        fs::write(&original, b"42\n").unwrap();
        fs::hard_link(&original, &log).unwrap();
        assert!(log_tail(&log).is_err());
        assert!(append_log(&log, &VecDeque::from([7]), 4).is_err());
        assert_eq!(fs::read(&original).unwrap(), b"42\n");
        assert_eq!(fs::read(&log).unwrap(), b"42\n");
    }

    #[test]
    fn a_missing_final_newline_cannot_merge_the_next_decision() {
        let dir = tempfile::tempdir().unwrap();
        for bytes in [b"1\n2".as_slice(), b"1\n2\n{\"cut\":"] {
            let path = dir.path().join("decisions");
            fs::write(&path, bytes).unwrap();
            let mut log = recent::<i32>(path.clone(), 4);
            log.push_back(3);
            append_log(&path, &log, 8).unwrap();
            assert_eq!(recent::<i32>(path, 4), VecDeque::from([1, 2, 3]));
        }
    }

    #[test]
    fn invalid_utf8_in_one_decision_does_not_hide_surrounding_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("decisions");
        fs::write(&path, b"0\n1\r\n\xff\n2\ninvalid\n3\n").unwrap();
        assert_eq!(recent::<i32>(path, 3), VecDeque::from([1, 2, 3]));
    }

    #[test]
    fn oversized_decision_files_restore_only_a_bounded_tail_before_compaction() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("decisions");
        let mut bytes = b"1\n".to_vec();
        bytes.resize(8 * 1024 * 1024 + 10, b'x');
        bytes.extend_from_slice(b"\n2\n");
        fs::write(&path, bytes).unwrap();
        let mut log = recent::<i32>(path.clone(), 4);
        assert_eq!(log, VecDeque::from([2]));
        log.push_back(3);
        append_log(&path, &log, 8).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"2\n3\n");
    }

    #[test]
    fn logs_remain_bounded_and_keep_order_on_compaction() {
        let work = tempfile::tempdir().unwrap();
        let path = work.path().join("decisions");
        let mut log = VecDeque::new();
        for n in 0..5 {
            if log.len() == 2 {
                log.pop_front();
            }
            log.push_back(n);
            append_log(&path, &log, 4).unwrap();
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "3\n4\n");
        assert_eq!(recent::<i32>(path, 2), log);
    }

    #[test]
    fn recover_mixed_queues_and_preserve_history_on_interrupted_writes() {
        let work = tempfile::tempdir().unwrap();
        let dir = work.path();
        let card = |id: &str, status: &str, created_at: i64| {
            serde_json::json!({
                "id":id,"status":status,"createdAt":created_at,"type":"tips","severity":"info","text":"fixture",
                "options":[],"theme":"t","refFiles":[],"refEventId":"test"
            })
        };
        let now = 16000;
        write_json(dir.join("history.json"), &[card("a", "answered", now)]).unwrap();
        write_json(
            dir.join("queue.json"),
            &[
                card("a", "pending", now),
                card("b", "pending", now),
                card("c", "read", now),
                card("d", "pending", now - crate::queue::TTL_SECS - 1),
            ],
        )
        .unwrap();
        for _ in 0..2 {
            let mut core = Core::empty(Settings::default());
            restore_cards(&mut core, dir, now);
            assert_eq!(core.queue.len(), 1);
            assert_eq!(core.queue[0].id, "b");
            assert_eq!(core.history.iter().map(|c| (&*c.id, &*c.status)).collect::<Vec<_>>(), vec![("a", "answered"), ("c", "read")]);
            crate::queue::persist_queue(&mut core, dir).unwrap();
        }
    }

    #[test]
    fn card_file_recovery_isolates_a_bad_record_and_suppresses_its_old_pending_copy() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let now = now_ts();
        let pending = |id: &str| Card { id: id.into(), status: "pending".into(), created_at: now, ..Default::default() };
        let answered = |id: &str| Card { status: "answered".into(), answer: format!("saved {id}"), ..pending(id) };
        let original = json!([answered("a"), {"id":"b", "status":"answered", "answer":42}, answered("c")]);
        let pending_rows = json!([pending("a"), pending("b"), pending("d"), {"id":"e", "options":43}, pending("f")]);
        let history = serde_json::to_vec_pretty(&original).unwrap();
        let queue = serde_json::to_vec(&pending_rows).unwrap();
        fs::write(dir.join("history.json"), &history).unwrap();
        fs::write(dir.join("queue.json"), &queue).unwrap();
        for _ in 0..2 {
            let (mut core, _) = load_persisted(dir).unwrap();
            assert_eq!(core.history.iter().map(|c| c.answer.as_str()).collect_vec(), ["saved a", "saved c"]);
            assert_eq!(core.pending().map(|c| c.id.as_str()).collect_vec(), ["d", "f"]);
            crate::queue::persist_queue(&mut core, dir).unwrap();
        }
        for (name, bytes) in [("history", history), ("queue", queue)] {
            let backup = dir.join(format!("{name}.invalid-{}.json", short_id(&bytes, 16)));
            assert_eq!(fs::read(backup).unwrap(), bytes);
        }
    }

    #[test]
    fn card_file_recovery_keeps_both_originals_if_either_file_cannot_be_read() {
        for bad in ["history.json", "queue.json"] {
            let temp = tempfile::tempdir().unwrap();
            let dir = temp.path();
            for name in ["history.json", "queue.json"] {
                fs::write(dir.join(name), if name == bad { "[{" } else { "[ ]\n" }).unwrap();
            }
            let (mut core, _) = load_persisted(dir).unwrap();
            assert!(crate::queue::persist_queue(&mut core, dir).is_err());
            for name in ["history.json", "queue.json"] {
                assert_eq!(fs::read_to_string(dir.join(name)).unwrap(), if name == bad { "[{" } else { "[ ]\n" });
            }
        }
    }

    #[test]
    fn card_file_recovery_checks_both_files_before_committing_either() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        fs::write(dir.join("history.json"), "[ ]\n").unwrap();
        let (mut core, _) = load_persisted(dir).unwrap();
        fs::write(dir.join("queue.json"), "[]\n").unwrap();
        core.history.push(Card { id: "new".into(), ..Default::default() });
        assert!(crate::queue::persist_queue(&mut core, dir).is_err());
        assert_eq!(fs::read_to_string(dir.join("history.json")).unwrap(), "[ ]\n");
        assert_eq!(fs::read_to_string(dir.join("queue.json")).unwrap(), "[]\n");
    }

    #[test]
    fn card_file_recovery_does_not_clobber_a_conflicting_backup() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let bytes = br#"[{"id":"a","malformed":true}]"#;
        fs::write(dir.join("history.json"), bytes).unwrap();
        let backup = dir.join(format!("history.invalid-{}.json", short_id(bytes, 16)));
        fs::write(&backup, b"prior data").unwrap();
        let (mut core, _) = load_persisted(dir).unwrap();
        assert!(crate::queue::persist_queue(&mut core, dir).is_err());
        assert_eq!(fs::read(&backup).unwrap(), b"prior data");
        assert_eq!(fs::read(dir.join("history.json")).unwrap(), bytes);
        assert!(!dir.join("queue.json").exists());
    }

    #[test]
    fn saving_cards_leaves_repaired_decision_logs_intact() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let log = dir.join("decision-log.jsonl");
        fs::create_dir(&log).unwrap();
        let (mut core, _) = load_persisted(dir).unwrap();
        fs::remove_dir(&log).unwrap();
        fs::write(&log, b"{\"restored\":true}\n").unwrap();
        save_core_locked(dir, &mut core);
        assert_eq!(fs::read(&log).unwrap(), b"{\"restored\":true}\n");
    }

    #[test]
    fn saving_cards_leaves_damaged_settings_for_the_settings_loader() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        fs::write(dir.join("settings.json"), b"{").unwrap();
        let (mut core, _) = load_persisted(dir).unwrap();
        save_core_locked(dir, &mut core);
        assert_eq!(fs::read(dir.join("settings.json")).unwrap(), b"{");
    }

    #[test]
    fn read_older_daily_totals_without_resetting_the_spent_budget() {
        let b: DailyBudget = serde_json::from_str(r#"{"date":"2026-12-18","used":43}"#).unwrap();
        assert_eq!((b.used, b.rejected), (43, 0));
        let old: Stats = serde_json::from_value(serde_json::json!({
           "date":"2001-01-01","cardsCreated":3,"answers":2,"unsatisfied":1,
           "totalCardsCreated":10,"totalAnswers":9,"totalUnsatisfied":0
        }))
        .unwrap();
        let mut stats = old;
        stats.roll_to_today();
        assert_eq!(stats.total_cards_created, 13);
        assert_eq!(stats.total_answers, 11);
        assert_eq!(stats.total_cards_evidence, 0);
        assert_eq!(serde_json::to_value(stats).unwrap()["totalUnsatisfied"], 1);
    }

    #[test]
    fn stats_roll_merges_day_change_only_once() {
        let mut s = Stats::today();
        s.cards_created = 5;
        s.answers = 2;
        s.unsatisfied = 1;
        // 伪造为旧日期 → roll 后当日清零、累计并入
        s.date = "2000-01-01".into();
        s.roll_to_today();
        assert_eq!(s.cards_created, 0);
        assert_eq!(s.total_cards_created, 5);
        assert_eq!(s.total_answers, 2);
        assert_eq!(s.total_unsatisfied, 1);
        assert_eq!(s.date, local_date());
        // 同日重复 roll 不重复计数
        s.roll_to_today();
        assert_eq!(s.total_cards_created, 5);
    }

    #[test]
    fn project_key_stable_and_isolating() {
        assert_eq!(project_key("C:/proj/foo"), project_key("C:/proj/foo"));
        assert_ne!(project_key("C:/proj/foo"), project_key("C:/proj/bar"));
        assert_eq!(project_key("x").len(), 16);
    }

    #[test]
    fn cognition_only_project_remains_selectable_after_restart() {
        assert_eq!(select_active_project(None, Some((20, "cognition-project".into()))), Some("cognition-project".into()));
    }

    #[test]
    fn recent_event_takes_priority_over_snapshot_fallback() {
        assert_eq!(
            select_active_project(Some((10, "active-event-project".into())), Some((99, "newer-snapshot-project".into())),),
            Some("active-event-project".into())
        );
    }
}
