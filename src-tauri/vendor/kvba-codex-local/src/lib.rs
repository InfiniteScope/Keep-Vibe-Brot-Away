//! Local, read-only Codex observer. The host grants one project root, controls
//! visibility of other sessions, supplies the sessions directory and a clock,
//! and decides whether the returned batch still belongs to the current grant.
//! No Codex configuration, HTTP endpoint, current directory or UI is required.

mod observer;
mod reader;
mod rollout;

pub use observer::{Observer, same_root};
use serde::{Deserialize, Serialize};

pub const EMITTER: &str = "codex-local";
pub const SCHEMA: &str = "kvba.event.v1";

/// A normalized boundary for the selected project. Payloads, tools, commands,
/// raw session UUIDs and messages have no fields on this wire type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub schema: String,
    pub id: String,
    pub emitter: String,
    pub event_type: String,
    pub ts: i64,
    pub project_path: String,
    pub session_id: String,
    pub excerpt: Excerpt,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Excerpt {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_since: Option<i64>,
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    #[default]
    Waiting,
    Active,
    Quiet,
    Ended,
    Interrupted,
    Unavailable,
}

#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Activity {
    /// The headline only describes the selected project.
    pub phase: Phase,
    pub last_activity_at: Option<i64>,
    pub sessions: Vec<SessionStatus>,
    pub recent: Vec<SessionStatus>,
}

#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionStatus {
    /// Opaque key for local correlation. Never part of the UI payload.
    #[serde(skip)]
    pub key: String,
    #[serde(skip)]
    id: String,
    #[serde(skip)]
    published: bool,
    #[serde(skip)]
    started_ms: i64,
    #[serde(skip)]
    updated_ms: i64,
    #[serde(skip)]
    pub active_since: i64,
    pub linked: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    pub phase: Phase,
    pub started_at: i64,
    pub last_activity_at: i64,
}

#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct Batch {
    /// An incomplete poll is never proof that a previously seen turn ended.
    /// Events from fully read records can still be processed.
    pub complete: bool,
    pub activity: Activity,
    pub events: Vec<Event>,
}
