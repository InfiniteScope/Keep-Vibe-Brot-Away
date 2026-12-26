//! KVBA 核心库入口:Tauri 应用装配(托盘、悬浮胶囊窗口、模块装配)

#[macro_use]
#[path = "../../shared/agent.rs"]
mod agent;

// Keep error types local to each boundary (HTTP, IPC, I/O and storage).
macro_rules! reject_if {
    ($invalid:expr, $error:expr $(,)?) => {
        return_if!($invalid, Err($error));
    };
}

// Grouped query results should never be silently ignored.
macro_rules! queries {
    (in $owner:ty; $($methods:tt)*) => { impl $owner { queries! { $($methods)* } } };
    ($($(#[$attr:meta])* $vis:vis $name:ident($($arg:tt)*) -> $ret:ty = $expr:expr;)+) => {$(
        $(#[$attr])*
        #[must_use = "query results have no effect until used"]
        $vis fn $name($($arg)*) -> $ret { $expr }
    )+};
}

// A declaration order is also the priority used by BTreeSet and review cards.
// Keep the enum and its total mapping together, including per-variant defaults.
macro_rules! catalog {
    ($(#[$attr:meta])* $vis:vis enum $kind:ident, $method:ident -> $ty:ty {
        $($(#[$prop:meta])* $key:ident => $value:expr),+ $(,)?
    }) => {
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, serde::Serialize, serde::Deserialize)]
        $(#[$attr])*
        $vis enum $kind { $($(#[$prop])* $key),+ }
        impl $kind {
            $vis fn $method(self) -> $ty { match self { $(Self::$key => $value),+ } }
        }
    };
}

// Fixed titles, impacts and review steps. Runtime details stay local.
type Guide = (&'static str, &'static str, &'static str);
macro_rules! guides {
    ($lookup:ident, enum $kind:ident { $($key:ident => $title:literal, $impact:literal, $next:literal;)+ }) => {
        guides!(enum $kind { $($key => $title, $impact, $next;)+ });
        impl $kind {
            fn from_title(title: &str) -> Option<Self> {
                match title { $($title => Some(Self::$key),)+ _ => None }
            }
        }
        pub(crate) fn $lookup(title: &str) -> Option<crate::Guide> {
            $kind::from_title(title).map($kind::guide)
        }
    };
    ($vis:vis enum $kind:ident { $($key:ident => $title:literal, $impact:literal, $next:literal;)+ }) => {
        catalog!(#[serde(rename_all = "camelCase")] $vis enum $kind, guide -> crate::Guide { $($key => ($title, $impact, $next)),+ });
    };
    (rows $($id:expr => $title:literal, $impact:literal, $next:literal;)+) => {
        [$(($id, ($title, $impact, $next))),+]
    };
}

// Stored records and the webview use the same field names. Keep each
// compatibility exception (aliases, defaults and omitted values) on its field.
macro_rules! records {
    // Keep external field names untouched. Directional types must not
    // accidentally gain an outbound (or inbound) serialization path.
    // Local accumulators and state have no wire format.
    // The same trait set can be shared by a group without changing the wire format.
    (derive $traits:tt $($record:item)+) => { records! { $(#[derive $traits] $record)+ } };
    ($format:ident derive $traits:tt $($record:item)+) => { records! { $format $(#[derive $traits] $record)+ } };
    (value $($record:item)+) => { $(#[derive(Clone, PartialEq, Eq)] $record)+ };
    (copy $($record:item)+) => { $(#[derive(Clone, Copy)] $record)+ };
    (resource $($record:item)+) => { $(#[must_use] $record)+ };
    (local $($record:item)+) => { $(#[derive(Debug, Clone)] $record)+ };
    (runtime $($record:item)+) => { $(#[derive(Default)] $record)+ };
    (input $($record:item)+) => { $(#[derive(Deserialize)] $record)+ };
    (view $($record:item)+) => { $(#[derive(Serialize)] #[serde(rename_all = "camelCase")] $record)+ };
    (output $($record:item)+) => { $(#[derive(Serialize)] $record)+ };
    (stored $($record:item)+) => { $(#[derive(Serialize, Deserialize)] $record)+ };
    (sealed $($record:item)+) => {
        $(#[derive(Serialize, Deserialize)] #[serde(deny_unknown_fields)] $record)+
    };
    (actions $($record:item)+) => {
        $(#[derive(Deserialize)] #[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)] $record)+
    };
    // Keep each persisted field next to its source or transformation.
    // The method's visibility is independent of the record's visibility.
    (projection $(#[$meta:meta])* $vis:vis struct $name:ident
        from $accessor:vis $owner:ident::$method:ident($($param:tt)*) { $($setup:tt)* }
        { $($(#[$attr:meta])* $access:vis $field:ident: $ty:ty $(= $expr:expr)?),+ $(,)? }
    ) => {
        records! { $(#[$meta])* $vis struct $name { $($(#[$attr])* $access $field: $ty,)+ } }
        impl $owner {
            $accessor fn $method($($param)*) -> $name {
                $($setup)*
                $name { $($field $(: $expr)?,)+ }
            }
        }
    };
    (defaults $(#[$attr:meta])* $name:ident {
        $($(#[$field_attr:meta])* $field:ident: $ty:ty $(= $init:expr)?),+ $(,)?
    }) => {
        records! { #[derive(Debug)] $(#[$attr])* pub struct $name { $($(#[$field_attr])* pub $field: $ty,)+ } }
        impl Default for $name {
            fn default() -> Self { Self { $($field: records!(@init $($init)?)),+ } }
        }
    };
    (@init) => { Default::default() };
    (@init $init:expr) => { $init };
    ($($record:item)+) => {
        $(#[derive(Clone, Serialize, Deserialize)] #[serde(rename_all = "camelCase")] $record)+
    };
}

// Expose simple UI actions with one Tauri application handle.
macro_rules! window_commands {
    ($($name:ident($app:ident $(, $param:ident: $ty:ty)*) => $action:expr;)+) => {$(
        #[tauri::command]
        pub fn $name($app: tauri::AppHandle, $($param:$ty),*) { $action }
    )+};
}

// IPC with injected state and an explicit return type per operation.
macro_rules! state_command {
    ($name:ident -> $ty:ty, |$state:ident $(, $arg:ident: $arg_ty:ty)*| $body:expr) => {
        #[tauri::command]
        pub fn $name($state: crate::state::App<'_>, $($arg: $arg_ty),*) -> $ty {
            $body
        }
    };
}

/// Shared vocabulary for project-scoped commands, records and event processing.
mod prelude {
    pub(crate) use crate::state::{EndpointInfo, save_core_locked};
    pub(crate) use crate::{
        cognition_store as store,
        events::{EventStore, MAX_INTENT_CHARS, NormalizedEvent, agent_family, truncate_chars},
        gate::{self, DecisionEntry, GatePass, GateVerdict},
        insight::{self, EvidenceKind, Insight, InsightType, RiskLevel, RiskSignal},
        llm::{self, AnalysisOut, fit_tokens},
        memory::Facts,
        process::{capture, quiet},
        project,
        project_state::ProjectState,
        queue::{self, Card, CooldownMap, MAX_PENDING},
        settings::{Settings, adjust, settings_get},
        state::{App, AppState, BatchItem, Core, ProjectLive, emit, now_ts, project_key, push_recent},
        windows, workflow,
        workunit::{self, ChangeScope, ChangeSet, Check, FileChange, QUIET, TestStatus, WorkUnit, WorkUnitMode, check, review},
    };
    pub(crate) use cap_std::fs::Dir;
    pub(crate) use chrono::Utc;
    pub(crate) use itertools::Itertools;
    pub(crate) use parking_lot::{Mutex, RwLock};
    pub(crate) use serde::{Deserialize, Serialize};
    pub(crate) use serde_json::{Value, json};
    pub(crate) use std::{
        cmp::Reverse,
        collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
        fs, io,
        path::{Path, PathBuf},
        sync::Arc,
        time::Duration,
    };
    pub(crate) use tauri::async_runtime::{spawn, spawn_blocking};
    pub(crate) use tauri::{AppHandle, Emitter, Manager};

    queries! {
        pub(crate) contains_any(text: &str, words: &[&str]) -> bool = words.iter().any(|word| text.contains(word));
        /// Short stable identifiers, in hex characters. Not used for credentials.
        pub(crate) short_id(data: impl AsRef<[u8]>, digits: usize) -> String = blake3::hash(data.as_ref()).to_hex()[..digits].into();
    }
}

mod briefing;
mod codex;
pub mod cognition_store;
pub mod crypto;
pub mod events;
pub mod gate;
pub mod http;
pub mod insight;
pub mod llm;
pub mod memory;
mod process;
mod project;
mod project_state;
pub mod queue;
pub mod settings;
pub mod state;
pub mod tray;
pub mod windows;
pub mod workflow;
pub mod workunit;

use tauri::Manager;

// Keep module declarations visible to rustfmt and the command allowlist
// explicit, including handlers in nested modules.
macro_rules! commands {
    ($($module:ident { $($($command:ident)::+),+ })+) => {
        tauri::generate_handler![$($(crate::$module::$($command)::+,)+)+]
    };
}

/// 应用入口:启用插件、初始化状态与后台服务、装配命令
pub fn run() {
    let mut context = tauri::generate_context!();
    if std::env::args_os().skip(1).any(|arg| arg == "--qqbot")
        && let Some(w) = context.config_mut().app.windows.iter_mut().find(|w| w.label == "settings")
    {
        w.url = tauri::WebviewUrl::App("index.html#qqbot".into());
        w.visible = true;
        w.center = true;
    }
    let startup_windows = windows::defer_startup(&mut context.config_mut().app.windows);
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            if argv.iter().any(|arg| arg == "--qqbot") {
                windows::settings_open(app.clone(), Some("qqbot".into()));
                return;
            }
            // 已有实例:唤起胶囊并提示
            when!(app.try_state::<std::sync::Arc<state::AppState>>().is_some() => windows::set_hidden(app, false));
        }))
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, Some(vec!["--autostart"])))
        .plugin(tauri_plugin_log::Builder::new().level(log::LevelFilter::Info).build())
        .setup(move |app| {
            let handle = app.handle();

            // 初始化全局状态(数据目录、设置、队列、记忆、统计等)
            let state_arc = match state::AppState::init(handle) {
                Ok(state) => state,
                Err(error) if error.is::<state::lease::Busy>() => {
                    log::warn!("{error}");
                    handle.exit(0);
                    return Ok(());
                }
                Err(error) => return Err(error.into()),
            };
            // manage 会移动所有权,这里留一份 Arc 给启动期的 facts 补生成
            app.manage(state_arc.clone());

            for config in &startup_windows {
                tauri::WebviewWindowBuilder::from_config(handle, config)?.build()?;
            }
            windows::setup(handle);

            #[cfg(target_os = "macos")]
            if let Err(error) = codex::leave::macos::install(&state_arc) {
                log::warn!("无法启用 macOS 原生退出确认，仍可从应用菜单或托盘安全退出。{error}");
            }

            // 启动本地 HTTP 摄入服务(127.0.0.1 随机端口 + 随机 token)
            crate::http::start_server(handle);

            for (key, live) in &state_arc.core.lock().projects {
                state_arc.briefings.schedule(key, state_arc.data_dir.join("projects").join(key), live.events.iter());
            }

            // 为"重启前已有事件、但 facts 还没生成"的活动项目补一次 facts:
            // 只在事件流入时 kick 会让 Agent 闲置期的项目永远拿不到记忆,
            // 主题恒为 framework-unknown → 知识卡每次同一句话 → 被正文去重全部挡死
            crate::briefing::recover(&state_arc);
            crate::memory::kick_facts_for_active(&state_arc);
            crate::codex::start(state_arc.clone());

            // 创建系统托盘
            crate::tray::build_tray(handle)?;

            // 后台任务:TTL 过期清扫 / 冷却矩阵衰减
            crate::queue::spawn_maintenance(state_arc);

            Ok(())
        })
        .invoke_handler(commands! {
            windows { capsule_set_state, dock_snap, panel_open, panel_close, capsule_hide, capsule_show, settings_open }
            settings { settings_get, settings_put }
            codex { leave::codex_set_project, leave::codex_leave_prompt, leave::codex_resolve_leave, leave::codex_retry }
            project_state { desktop::project_handoff, desktop::acknowledge_handoff, desktop::record_project_decision, orientation::preview_handoff_analysis, orientation::analyze_handoff }
            workunit { review::review_worktree }
            briefing { briefing_projects, briefing_view, briefing_preview, briefing_apply, briefing_pair, briefing_query, briefing_qq }
            queue { queue_listen, queue_mark_read, queue_answer, queue_dismiss, queue_mute_theme }
            gate { decision_log_list }
            state { history_list, endpoint_info, facts_get, stats_info }
            workflow { work_units_list, insights_list }
            crypto { secrets_put, secrets_test }
            llm { budget::budget_info, llm_test_connection }
            tray { quit_app }
        })
        .build(context)
        .expect("KVBA 启动失败")
        .run(codex::leave::on_event);
}
