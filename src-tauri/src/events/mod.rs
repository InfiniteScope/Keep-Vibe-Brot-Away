//! 归一化事件 Schema + 摄入 + 滚动落盘(每项目 events.log JSONL,最近 200 条且至多 8 MiB)

use crate::prelude::*;

pub(crate) mod recovery;

pub const SCHEMA: &str = "kvba.event.v1";

pub const MAX_DIFF_CHARS: usize = 6000;
pub const MAX_INTENT_CHARS: usize = 500;
pub const MAX_FILES: usize = 32;
pub const ROLLING_LIMIT: usize = 200;

/// 将同一 Agent 的不同适配器实现归为一个来源，同时隔离不同 Agent 恰好同名的会话。
pub fn agent_family(emitter: &str) -> &str {
    ["claude-code", "opencode", "codex", "qoder"].into_iter().find(|prefix| emitter.starts_with(prefix)).unwrap_or(emitter)
}

// The public session id stays unchanged. Internally, a successful retry must
// refer to the same agent family. Legacy and local Codex sessions use the raw key.
pub(crate) fn session_key(agent: &str, id: &str) -> String {
    return_if!(agent.is_empty() || agent == crate::codex::EMITTER, id.to_owned());
    let family = agent_family(agent);
    format!("{}:{family}:{id}", family.len())
}

pub const EVENT_TYPES: &[&str] =
    &["tool.completed", "tool.started", "turn.started", "turn.aborted", "turn.ended", "message.updated", "session.ended"];

pub const MAX_COMMAND_CHARS: usize = 2000;
pub const MAX_CWD_CHARS: usize = 512;
pub const MAX_OUTPUT_CHARS: usize = 2000;
pub const MAX_OUTPUT_REF_CHARS: usize = 1024;

/// 只有这两种来源的 exit_code 才能推出测试结果;`unknown` 一律保持 Unknown。
pub const RELIABLE_RESULT_SOURCES: &[&str] = &["transcript", "adapter"];

/// 一次命令执行的独立证据。`kvba.event.v1` 的可选扩展:旧事件没有该字段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ExecutionEvidence {
    /// 幂等键:适配器提供的执行/工具调用 ID;缺失时由服务端生成。
    pub id: String,
    pub command: String,
    pub cwd: String,
    /// 秒级时间戳;拿不到开始时间时等于结束时间。
    pub started_at: i64,
    pub ended_at: i64,
    pub exit_code: Option<i32>,
    /// transcript / adapter / unknown。unknown 不得携带 exit_code。
    pub result_source: String,
    /// 输出证据定位符,例如 `<transcript>#<tool_use_id>`。
    pub output_ref: String,
    pub output_excerpt: String,
}

records! { derive(Debug, Default, PartialEq, Eq)
    #[serde(default)] pub struct Excerpt {
        pub files: Vec<String>, pub diff_head: String, pub intent: String,
        pub has_error_path: bool, pub has_api_call: bool, pub todo_or_fixme: bool, pub line_delta: i64,
        /// Only the reserved local observer can supply a compact activity span.
        #[serde(skip_serializing_if = "Option::is_none")] pub active_since: Option<i64>,
        /// Optional structured process result. Legacy events never imply success.
        #[serde(skip_serializing_if = "Option::is_none")] pub exit_code: Option<i32>,
    }

    #[serde(default)] pub struct NormalizedEvent {
        pub schema: String, pub id: String, pub emitter: String,
        pub event_type: String, pub tool_name: String, pub ts: i64,
        pub project_path: String, pub session_id: String, pub excerpt: Excerpt,
        #[serde(skip_serializing_if = "Option::is_none")] pub execution: Option<ExecutionEvidence>,
    }
}

impl NormalizedEvent {
    queries! {
        pub(crate) active_since(&self) -> i64 =
            self.excerpt.active_since.filter(|t| self.emitter == crate::codex::EMITTER && (1..=self.ts).contains(t)).unwrap_or(self.ts);
        pub(crate) session(&self) -> String =
            if self.session_id.is_empty() { format!("emitter:{}", self.emitter) } else { self.session_id.clone() };
        pub(crate) activity_key(&self) -> String = session_key(&self.emitter, &self.session());
        legacy_shell_result(&self) -> bool =
            self.event_type == "tool.completed" && self.execution.is_none() && self.excerpt.exit_code.is_some()
                && matches!(self.tool_name.as_str(), "bash" | "powershell");
    }

    /// 校验 + 截断清洗(容错:适配器可能传脏数据)
    pub fn sanitize(mut self) -> Result<Self, String> {
        reject_if!(self.schema != SCHEMA, format!("未知 schema:{}", self.schema));
        reject_if!(!EVENT_TYPES.contains(&self.event_type.as_str()), format!("未知 eventType:{}", self.event_type));
        reject_if!(self.project_path.trim().is_empty(), "缺少 projectPath".into());
        reject_if!(self.ts <= 0, "缺少或非法时间戳".into());
        // 适配器上报毫秒时间戳 → 归一化为秒(门控/队列内部统一秒)
        self.ts = normalize_seconds(self.ts);
        // Truncate only when necessary, always on UTF-8 boundaries.
        let NormalizedEvent { excerpt, tool_name, emitter, session_id, .. } = &mut self;
        let limits = [(&mut excerpt.diff_head, MAX_DIFF_CHARS), (&mut excerpt.intent, MAX_INTENT_CHARS)];
        for (value, limit) in limits.into_iter().chain([(tool_name, 64), (emitter, 48)]) {
            value.truncate(value.char_indices().nth(limit).map_or(value.len(), |(i, _)| i));
        }
        compact_identifier(session_id);
        self.excerpt.files.truncate(MAX_FILES);

        if let Some(mut exec) = self.execution.take() {
            // Never promote an untrusted execution via an older, conflicting excerpt.
            self.excerpt.exit_code = None;
            let synthetic = (exec.id.trim().is_empty() && self.id.trim().is_empty()).then(|| {
                let directory = crate::state::normalize_project_path(&exec.cwd);
                short_id(serde_json::to_vec(&(directory, exec.command.trim())).unwrap(), 32)
            });
            exec.command = truncate_chars(exec.command.trim(), MAX_COMMAND_CHARS);
            exec.cwd = exec.cwd.trim().chars().take(MAX_CWD_CHARS).collect();
            exec.output_ref = exec.output_ref.chars().take(MAX_OUTPUT_REF_CHARS).collect();
            exec.output_excerpt = truncate_chars(&exec.output_excerpt, MAX_OUTPUT_CHARS);
            exec.started_at = normalize_seconds(exec.started_at);
            exec.ended_at = normalize_seconds(exec.ended_at);
            if exec.ended_at <= 0 {
                exec.ended_at = self.ts;
            }
            if exec.started_at <= 0 {
                exec.started_at = exec.ended_at;
            }
            if !RELIABLE_RESULT_SOURCES.contains(&exec.result_source.as_str()) {
                exec.result_source = "unknown".into();
            }
            // 没有可靠来源就不能携带退出码,否则会把 Unknown 伪装成已判定
            if exec.result_source == "unknown" {
                exec.exit_code = None;
            }
            if exec.id.trim().is_empty() {
                exec.id = if let Some(scope) = synthetic {
                    let key = (hash_event(&self), scope, exec.started_at, exec.ended_at, &exec.result_source, exec.exit_code);
                    format!("exec-{}", short_id(serde_json::to_vec(&key).unwrap(), 32))
                } else {
                    format!("exec-{}", self.id)
                };
            }
            compact_identifier(&mut exec.id);
            // 没有命令文本不算一次命令执行
            if !exec.command.is_empty() {
                self.execution = Some(exec);
            }
        }

        // id:缺失时用 blake3 确定性生成
        when!(self.id.trim().is_empty() => self.id = hash_event(&self));
        Ok(self)
    }
}

/// Bound opaque IDs without collapsing two sessions with a long shared prefix.
fn compact_identifier(value: &mut String) {
    if value.chars().nth(96).is_some() {
        *value = format!("{}#{}", truncate_chars(value, 63), short_id(value.as_bytes(), 32));
    }
}

/// 稳定哈希(用于去重/指纹)
pub fn hash_event(e: &NormalizedEvent) -> String {
    let seed = format!("{}|{}|{}|{}|{}|{}", e.emitter, e.event_type, e.ts, e.project_path, e.session_id, e.excerpt.intent);
    if let Some(exec) = &e.execution {
        return short_id(format!("{seed}|exec:{}", exec.id), 16);
    }
    fingerprint(seed, e.excerpt.exit_code)
}

fn fingerprint(seed: String, code: Option<i32>) -> String {
    short_id(if let Some(c) = code { format!("{seed}|exit:{c}") } else { seed }, 16)
}

/// 普通事件的内容指纹:project|eventType|tool|intent|文件名|事件秒。
/// 刻意不含 id / emitter / diff 正文，但包含规范化 Agent 家族与 session：同一
/// Claude 会话的 bridge/hook/watcher 仍可合并，不同 Agent 或并发会话不会互相
/// 吞掉工具与测试证据。session 缺失时只能退化到 Agent 家族；边界再使用精确
/// emitter，避免两个无 session 的适配器互相吞掉收口信号。
/// 文件名只取 basename,避免一边给绝对路径、一边给相对路径。
/// 有退出码的旧命令通知须匹配完整的归一化事件，避免吞掉同秒复查。
pub fn content_fingerprint(e: &NormalizedEvent) -> String {
    // Local Codex records carry a stable id per session/turn/phase. Two short
    // turns with empty excerpts can legitimately end within the same second.
    return_if!(e.emitter == crate::codex::EMITTER, format!("codex-local:{}", e.id));
    // Older shell hooks have no execution ID. Preserve distinct same-second
    // retries and require the entire normalized notification to match.
    return_if!(e.legacy_shell_result(), short_id(serde_json::to_vec(e).unwrap(), 16));
    let NormalizedEvent { project_path, event_type, tool_name, emitter, ts, session_id, excerpt, .. } = e;
    let (files, family) = (excerpt.files.iter().map(|f| base_name(f)).sorted_unstable().dedup().join(","), agent_family(emitter));
    let identity = if session_id.is_empty() { family.to_owned() } else { format!("{family}|{session_id}") };
    if emitter == "qoder-hook" && event_type == "turn.ended" && !e.id.is_empty() {
        // A stable Stop id distinguishes two turns in one second and also
        // keeps a late retransmission of the same Stop idempotent.
        return short_id(serde_json::to_vec(&(project_path, event_type, tool_name, &identity, &e.id)).unwrap(), 16);
    }
    let boundary = match event_type.as_str() {
        "turn.ended" if emitter == "opencode-plugin" => e.id.as_str(),
        "turn.ended" | "session.ended" if session_id.is_empty() => emitter,
        "turn.ended" | "session.ended" => &identity,
        _ => "",
    };
    // Retransmissions may have a different timestamp, distinct runs may share one.
    if let Some(exec) = e.execution.as_ref().filter(|x| !x.id.is_empty()) {
        return short_id(format!("{project_path}|{event_type}|{tool_name}|{identity}|exec:{}", exec.id), 16);
    }
    let seed = format!("{project_path}|{event_type}|{tool_name}|{}|{files}|{ts}|{identity}|{boundary}", excerpt.intent);
    fingerprint(seed, e.excerpt.exit_code)
}

queries! { pub(crate) base_name(p: &str) -> &str = p.rsplit(['/', '\\']).next().unwrap_or(p); }

/// 内容判重缓冲的保鲜期(秒)与硬上限
pub const CONTENT_DEDUP_SECS: i64 = 5;
pub const CONTENT_DEDUP_MAX: usize = 512;

/// 短期判重:命中返回 true;未命中则登记。
/// 纯函数(不依赖 AppState),事件到达顺序可能轻微乱序,故按时间窗整体清理。
pub fn seen_or_record(buf: &mut VecDeque<(i64, String)>, ts: i64, fp: &str) -> bool {
    return_if!(seen(buf, ts, fp), true);
    remember(buf, ts, fp.to_owned());
    false
}

fn seen(buf: &mut VecDeque<(i64, String)>, ts: i64, fp: &str) -> bool {
    let cutoff = ts.saturating_sub(CONTENT_DEDUP_SECS);
    let hit = buf.iter().any(|(t, prior)| *t >= cutoff && prior == fp);
    // A duplicate still ages out unrelated fingerprints. A miss only does
    // so in remember(), once the new event has committed.
    if hit {
        buf.retain(|(t, _)| *t >= cutoff);
    }
    hit
}

fn remember(buf: &mut VecDeque<(i64, String)>, ts: i64, fp: String) {
    buf.retain(|(t, _)| *t >= ts.saturating_sub(CONTENT_DEDUP_SECS));
    push_recent(buf, (ts, fp), CONTENT_DEDUP_MAX);
}

queries! { pub(crate) truncate_chars(s: &str, max: usize) -> String = s.chars().take(max).collect(); }

fn normalize_seconds(ts: i64) -> i64 {
    if ts > 1_000_000_000_000 { ts / 1000 } else { ts }
}

/// 事件存储:内存窗口 + JSONL 滚动落盘(无实例状态,全部为关联函数)
pub struct EventStore;

#[derive(Debug, thiserror::Error)]
#[error("事件日志未能保存，请检查数据目录后重试。")]
pub(crate) struct StoreUnavailable;

// The content cache deliberately expires after five seconds. A stable
// execution or turn ID is stronger evidence, even after an application restart.
fn replayed(live: &ProjectLive, ev: &NormalizedEvent) -> bool {
    let boundary = ev.emitter == crate::codex::EMITTER
        || (matches!(ev.emitter.as_str(), "qoder-hook" | "opencode-plugin") && ev.event_type == "turn.ended");
    let execution = ev.execution.as_ref().filter(|e| ev.event_type == "tool.completed" && !e.id.is_empty());
    if !boundary && execution.is_none() {
        // A WorkUnit retains only a summary, so a reused wrapper ID alone
        // cannot establish a legacy replay after the raw event has rotated.
        return ev.legacy_shell_result() && live.events.contains(ev);
    }
    let session = ev.activity_key();
    live.events.iter().rev().any(|e| {
        let hit = boundary && e.emitter == ev.emitter && e.id == ev.id
            || execution.is_some_and(|x| e.event_type == "tool.completed" && e.execution.as_ref().is_some_and(|y| y.id == x.id));
        hit && e.activity_key() == session
    }) || live.work_units.iter().rev().any(|u| {
        let hit = boundary && u.agent == ev.emitter && u.events.contains(&ev.id)
            || execution.is_some_and(|x| u.executions.iter().any(|y| y.id == x.id));
        hit && u.activity_key() == session
    })
}

// Under the core lock. Do not consume an ID, change the active project or
// schedule downstream work until its complete event window has been written.
fn accept(
    core: &mut Core, dir: &Path, key: &str, ev: &NormalizedEvent, fp: String,
    accepted: impl FnOnce(&mut ProjectLive, Option<workunit::CompletedWorkUnit>),
) -> anyhow::Result<bool> {
    return_if!(core.projects.get(key).is_some_and(|live| replayed(live, ev)), Ok(false));
    return_if!(seen(&mut core.recent_event_fp, ev.ts, &fp), Ok(false));
    let mut initial = ProjectLive::default();
    let live = core.projects.get_mut(key).unwrap_or(&mut initial);
    let turn = crate::state::lease::project_directory(dir, key)
        .map_err(anyhow::Error::from)
        .and_then(|directory| recovery::commit(&directory.join("events.log"), live, ev))
        .map_err(|e| {
            log::warn!("项目 {key} 的事件日志未能保存。{e}");
            StoreUnavailable
        })?;
    remember(&mut core.recent_event_fp, ev.ts, fp);
    core.active_project = Some(key.to_owned());
    core.last_event_in = Some(now_ts());
    core.events_ingested += 1;
    accepted(core.projects.entry(key.to_owned()).or_insert(initial), turn);
    Ok(true)
}

impl EventStore {
    /// 摄入事件:清洗 → 内容判重 → 滚动落盘 → 分发。
    /// 返回 `None` 表示与 5s 内已摄入的事件内容重复(被静默丢弃,调用方仍应 ACK 200)。
    pub fn ingest(state: &Arc<AppState>, ev: NormalizedEvent) -> anyhow::Result<Option<NormalizedEvent>> {
        Self::ingest_if_current(state, ev, None)
    }

    pub(crate) fn ingest_if_current(
        state: &Arc<AppState>, ev: NormalizedEvent, expected: Option<crate::codex::Connection>,
    ) -> anyhow::Result<Option<NormalizedEvent>> {
        let ev = ev.sanitize().map_err(anyhow::Error::msg)?;
        let (key, fp) = (project_key(&ev.project_path), content_fingerprint(&ev));
        {
            let mut core = state.core.lock();
            return_if!(expected.is_some_and(|link| link != core.connection || core.codex_leave.exiting), Ok(None));
            // When local Codex observation is enabled, a legacy notify hook
            // cannot bypass the project filter or duplicate a completion.
            let (selected, local) = (core.settings.codex_project.as_deref(), ev.emitter == crate::codex::EMITTER);
            return_if!(!local && selected.is_some() && agent_family(&ev.emitter) == "codex", Ok(None));
            return_if!(local && selected != Some(&ev.project_path), Ok(None));
            let link = local.then_some(core.connection);
            let dir = state.profile().map_err(|_| StoreUnavailable)?;
            let saved = accept(&mut core, dir, &key, &ev, fp, |live, turn| {
                state.briefings.activity(&key, &ev.activity_key(), ev.active_since(), ev.ts);
                if local {
                    review::Opening::update(state, live, &ev);
                }
                if let Some(turn) = turn {
                    crate::workflow::schedule_boundary(state, live, &ev, turn, link);
                }
            })?;
            return_if!(!saved, Ok(None));
        }
        emit(&state.app, "activity:changed", &());
        Ok(Some(ev))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(emitter: &str, id: &str, tool: &str, intent: &str, files: &[&str], ts: i64) -> NormalizedEvent {
        NormalizedEvent {
            schema: SCHEMA.into(),
            id: id.into(),
            emitter: emitter.into(),
            event_type: "tool.completed".into(),
            tool_name: tool.into(),
            ts,
            project_path: "C:/repo/app".into(),
            session_id: format!("sess-{emitter}"),
            execution: None,
            excerpt: Excerpt {
                files: files.iter().map(|s| s.to_string()).collect(),
                diff_head: format!("diff-of-{emitter}"),
                intent: intent.into(),
                ..Default::default()
            },
        }
    }

    #[test]
    fn content_fingerprint_is_emitter_agnostic() {
        // 同一会话动作被 bridge 与 watcher 各报一遍:id / emitter / diff 不同
        let a = ev("claude-code-bridge", "id-1", "edit", "改登录", &["C:/repo/app/src/a.ts"], 1000);
        let mut b = ev("claude-code-watcher", "id-2", "edit", "改登录", &["C:/repo/app/src/a.ts"], 1000);
        b.session_id = a.session_id.clone();
        assert_eq!(content_fingerprint(&a), content_fingerprint(&b));
    }

    #[test]
    fn path_style_and_file_order_do_not_change_fingerprint() {
        let a = ev("claude-code-bridge", "1", "edit", "", &["C:/repo/app/src/a.ts", "src/b.ts"], 1000);
        let mut b = ev("claude-code-watcher", "2", "edit", "", &["b.ts", "app/src/a.ts"], 1000);
        b.session_id = a.session_id.clone();
        assert_eq!(content_fingerprint(&a), content_fingerprint(&b));
    }

    #[test]
    fn tool_fingerprint_separates_agents_and_sessions() {
        let mut first = ev("claude-code-bridge", "1", "bash", "$ cargo test", &[], 1000);
        first.session_id = "session-a".into();
        let mut other_session = first.clone();
        other_session.session_id = "session-b".into();
        assert_ne!(content_fingerprint(&first), content_fingerprint(&other_session));

        let mut other_agent = first.clone();
        other_agent.emitter = "opencode-plugin".into();
        assert_ne!(content_fingerprint(&first), content_fingerprint(&other_agent));
    }

    #[test]
    fn a_retransmitted_success_or_stop_cannot_close_a_new_turn_after_the_dedup_window() {
        let call = |id: &str, ts: i64, exit: i32| {
            let mut e = ev("qoder-hook", id, "bash", "npm test", &[], ts);
            e.execution = Some(ExecutionEvidence {
                id: id.into(),
                command: "npm test".into(),
                cwd: "C:/repo/app".into(),
                exit_code: Some(exit),
                result_source: "transcript".into(),
                ..Default::default()
            });
            e.sanitize().unwrap()
        };
        let passed = call("a", 1000, 0);
        let mut stop = ev("qoder-hook", "stop-a", "Stop", "回合结束", &[], 1001);
        stop.event_type = "turn.ended".into();
        let mut live = ProjectLive::default();
        live.events.extend([passed.clone(), stop.clone()]);
        let unit = workunit::aggregate_at_boundary(&live.events, &stop.id).unwrap().work_unit;
        let failed = call("b", 1010, 1);
        assert!(!replayed(&live, &failed));
        live.events.push_back(failed.clone());
        let mut retry = passed.clone();
        retry.ts = 1011;
        retry.id = "new-wrapper-id".into();
        assert!(replayed(&live, &retry));
        // The raw event log is shorter than the stored evidence in busy projects.
        live.work_units.push_back(unit);
        live.events.clear();
        live.events.push_back(failed);
        assert!(replayed(&live, &retry));
        stop.ts = 1012;
        assert!(replayed(&live, &stop));
        stop.id = "stop-b".into();
        assert!(!replayed(&live, &stop));
        retry.session_id = "independent".into();
        assert!(!replayed(&live, &retry));
        live.events.push_back(stop);
        let result = workunit::aggregate_at_boundary(&live.events, "stop-b").unwrap();
        assert_eq!(result.work_unit.checks().next().unwrap().status, TestStatus::Failed);
    }

    #[test]
    fn qoder_stop_keeps_same_second_turns_separate_but_merges_retransmissions() {
        let mut stop = ev("qoder-hook", "turn-a", "Stop", "本轮结束", &[], 1000);
        stop.event_type = "turn.ended".into();
        stop.session_id = "session".into();
        let mut next = stop.clone();
        next.id = "turn-b".into();
        assert_ne!(content_fingerprint(&stop), content_fingerprint(&next));
        let mut retry = stop.clone();
        retry.ts += 1;
        assert_eq!(content_fingerprint(&stop), content_fingerprint(&retry));
        retry.session_id = "other".into();
        assert_ne!(content_fingerprint(&stop), content_fingerprint(&retry));
    }

    // Feed the wire representation through the same two deduplication checks
    // as ingest, closing each turn synchronously without a desktop runtime.
    fn receive(live: &mut ProjectLive, recent: &mut VecDeque<(i64, String)>, wire: Value) -> bool {
        let bytes = serde_json::to_vec(&wire).unwrap();
        let e = serde_json::from_slice::<NormalizedEvent>(&bytes).unwrap().sanitize().unwrap();
        if replayed(live, &e) || seen_or_record(recent, e.ts, &content_fingerprint(&e)) {
            return false;
        }
        recovery::append(live, e.clone());
        if workunit::is_completion_boundary(&e) {
            let turn = recovery::aggregate(live, &e.id).unwrap();
            assert!(live.record(&turn.work_unit, &[]));
        }
        true
    }

    fn shell(id: &str, ts: i64, code: i32) -> Value {
        json!({"schema":SCHEMA,"emitter":"qoder-hook","sessionId":"s","projectPath":"C:/repo/app",
            "eventType":"tool.completed","toolName":"bash","id":id,"ts":ts,
            "excerpt":{"intent":"npm test","exitCode":code}})
    }

    fn stop(id: &str, ts: i64) -> Value {
        json!({"schema":SCHEMA,"emitter":"qoder-hook","sessionId":"s","projectPath":"C:/repo/app",
            "eventType":"turn.ended","toolName":"Stop","id":id,"ts":ts})
    }

    #[test]
    fn an_unwritten_execution_and_boundary_can_each_be_retried_once() {
        let profile = tempfile::tempdir().unwrap();
        let root = profile.path();
        let key = project_key("C:/repo/app");
        let dir = crate::state::lease::project_directory(root, &key).unwrap();
        let log = dir.join("events.log");
        let mut core = Core::default();
        let mut check = shell("run", 1000, 1);
        check["execution"] = json!({"id":"exec-1","cwd":"C:/repo/app","command":"npm test","resultSource":"adapter","exitCode":1});
        let end = stop("end", 1001);
        let receive = |core: &mut Core, msg: &Value, downstream: bool| {
            let e = serde_json::from_value::<NormalizedEvent>(msg.clone()).unwrap().sanitize().unwrap();
            accept(core, root, &key, &e, content_fingerprint(&e), |live, turn| {
                assert!(downstream, "failed and duplicate writes must not reach the worker");
                assert_eq!(live.events.back(), Some(&e));
                assert_eq!(turn.is_some(), e.event_type == "turn.ended");
                assert_eq!(fs::read_to_string(&log).unwrap().lines().count(), live.events.len());
            })
        };
        fs::create_dir(&log).unwrap();
        assert!(receive(&mut core, &check, false).unwrap_err().is::<StoreUnavailable>());
        assert!(core.recent_event_fp.is_empty() && core.active_project.is_none() && core.projects.is_empty());
        assert_eq!(core.events_ingested, 0);
        fs::rename(&log, dir.join("aside")).unwrap();
        assert!(receive(&mut core, &check, true).unwrap());
        assert!(!receive(&mut core, &check, false).unwrap());

        let saved = fs::read_to_string(&log).unwrap();
        let changed = saved.replace("exec-1", "exec-2");
        assert_ne!(changed, saved);
        fs::write(&log, &changed).unwrap();
        assert!(receive(&mut core, &end, false).unwrap_err().is::<StoreUnavailable>());
        assert_eq!(fs::read_to_string(&log).unwrap(), changed);
        assert_eq!((core.projects[&key].events.len(), core.recent_event_fp.len(), core.events_ingested), (1, 1, 1));
        fs::write(&log, saved).unwrap();
        assert!(receive(&mut core, &end, true).unwrap());
        assert!(!receive(&mut core, &end, false).unwrap());
        assert_eq!(core.events_ingested, 2);

        // Simulate interruption before the asynchronous worker committed.
        for _ in 0..2 {
            let (mut restarted, blocked) = crate::state::load_persisted(root).unwrap();
            assert!(blocked.is_empty());
            let live = &restarted.projects[&key];
            assert_eq!((live.events.len(), live.work_units.len()), (2, 1));
            assert_eq!(live.snapshot(&key).unresolved().groups.len(), 1);
            assert!(!receive(&mut restarted, &check, false).unwrap());
            assert!(!receive(&mut restarted, &end, false).unwrap());
        }
    }

    #[test]
    fn a_legacy_shell_replay_after_the_short_window_cannot_clear_a_later_failure() {
        let (mut live, mut recent) = (ProjectLive::default(), VecDeque::new());
        let key = project_key("C:/repo/app");
        let original = shell("a", 1000, 0);
        for msg in [original.clone(), stop("one", 1001), shell("b", 1010, 1), stop("two", 1011)] {
            assert!(receive(&mut live, &mut recent, msg));
        }
        assert_eq!(live.snapshot(&key).unresolved().groups.len(), 1);
        let accepted = receive(&mut live, &mut recent, original);
        assert!(receive(&mut live, &mut recent, stop("three", 1012)));
        assert_eq!(live.snapshot(&key).unresolved().groups.len(), 1);
        assert!(!accepted);
        // Reusing a wrapper ID at a different time is a real retry.
        assert!(receive(&mut live, &mut recent, shell("a", 1013, 0)));
        assert!(receive(&mut live, &mut recent, stop("four", 1014)));
        assert!(live.snapshot(&key).unresolved().groups.is_empty());
    }

    #[test]
    fn powershell_replay_requires_the_whole_normalized_event() {
        let (mut live, mut recent) = (ProjectLive::default(), VecDeque::new());
        let mut first = shell("shared", 1000, 0);
        first["toolName"] = json!("powershell");
        first["excerpt"]["files"] = json!(["web/test.js"]);
        let mut other = first.clone();
        other["excerpt"]["files"] = json!(["api/test.js"]);
        assert!(receive(&mut live, &mut recent, first.clone()));
        assert!(receive(&mut live, &mut recent, other));
        recent.clear();
        assert!(!receive(&mut live, &mut recent, first));
    }

    #[test]
    fn distinct_same_second_shell_runs_and_scoped_checks_stay_independent() {
        let (mut live, mut recent) = (ProjectLive::default(), VecDeque::new());
        let key = project_key("C:/repo/app");
        for (id, boundary, code) in [("a", "one", 0), ("a", "two", 1), ("b", "three", 0)] {
            assert!(receive(&mut live, &mut recent, shell(id, 1000, code)), "{boundary}");
            assert!(receive(&mut live, &mut recent, stop(boundary, 1000)));
            assert_eq!(live.snapshot(&key).unresolved().groups.is_empty(), code == 0);
        }
        for (id, cwd, code, pending) in [("c", "web", 1, 1), ("d", "api", 0, 1), ("e", "web", 0, 0)] {
            let mut call = shell("a", 1000, code);
            call["execution"] =
                json!({"id":id,"cwd":format!("C:/repo/app/{cwd}"),"command":"npm test","resultSource":"adapter","exitCode":code});
            assert!(receive(&mut live, &mut recent, call));
            assert!(receive(&mut live, &mut recent, stop(id, 1000)));
            assert_eq!(live.snapshot(&key).unresolved().groups.len(), pending);
        }
    }

    #[test]
    fn boundary_fingerprint_keeps_concurrent_sessions_separate() {
        let mut first = ev("claude-code-bridge", "1", "", "回合结束", &[], 1000);
        first.event_type = "turn.ended".into();
        first.session_id = "session-a".into();
        let mut second = first.clone();
        second.id = "2".into();
        second.emitter = "claude-code-hook".into();
        second.session_id = "session-b".into();
        assert_ne!(content_fingerprint(&first), content_fingerprint(&second));

        second.session_id = first.session_id.clone();
        assert_eq!(content_fingerprint(&first), content_fingerprint(&second));

        first.session_id.clear();
        second.session_id.clear();
        assert_ne!(content_fingerprint(&first), content_fingerprint(&second));

        second.session_id = "session-a".into();
        first.session_id = "session-a".into();
        second.emitter = "opencode-plugin".into();
        assert_ne!(content_fingerprint(&first), content_fingerprint(&second));
    }

    #[test]
    fn different_files_or_intents_are_not_duplicates() {
        let base = ev("bridge", "1", "edit", "改登录", &["src/a.ts"], 1000);
        let other_file = ev("bridge", "2", "edit", "改登录", &["src/z.ts"], 1000);
        let other_intent = ev("bridge", "3", "edit", "改支付", &["src/a.ts"], 1000);
        let other_tool = ev("bridge", "4", "read", "改登录", &["src/a.ts"], 1000);
        let fp = content_fingerprint(&base);
        for other in [&other_file, &other_intent, &other_tool] {
            assert_ne!(fp, content_fingerprint(other));
        }
    }

    #[test]
    fn seen_or_record_dedups_within_window_then_forgets() {
        let mut buf = VecDeque::new();
        let fp = content_fingerprint(&ev("bridge", "1", "edit", "x", &["a.ts"], 1000));
        assert!(!seen_or_record(&mut buf, 999, "older"));
        assert!(!seen_or_record(&mut buf, 1000, &fp));
        assert!(seen_or_record(&mut buf, 1000, &fp), "同一秒内应判重");
        assert!(seen_or_record(&mut buf, 1000 + CONTENT_DEDUP_SECS, &fp), "保鲜期边界内仍判重");
        assert_eq!(buf.len(), 1, "命中重复事件也会清理过期条目");
        assert!(!seen_or_record(&mut buf, 1000 + CONTENT_DEDUP_SECS + 1, &fp), "超窗后应重新放行");
        assert_eq!(buf.len(), 1, "过期条目应被清掉");
    }
    #[test]
    fn qoder_hook_is_its_own_agent_family() {
        assert_eq!(agent_family("qoder-hook"), "qoder");
        assert_ne!(agent_family("qoder-hook"), agent_family("claude-code-hook"));
    }

    #[test]
    fn content_fingerprint_separates_execution_ids() {
        let mut first = ev("bridge", "1", "bash", "cargo test", &[], 1000);
        first.execution = Some(ExecutionEvidence { id: "call-1".into(), command: "cargo test".into(), ..Default::default() });
        let retransmitted = first.clone();
        let mut retransmitted_late = first.clone();
        retransmitted_late.ts = 1001;
        let mut second_run = first.clone();
        second_run.execution = Some(ExecutionEvidence { id: "call-2".into(), command: "cargo test".into(), ..Default::default() });
        assert_eq!(content_fingerprint(&first), content_fingerprint(&retransmitted), "同一执行的重传应合并");
        assert_eq!(content_fingerprint(&first), content_fingerprint(&retransmitted_late), "重传时间戳不同也应合并");
        assert_ne!(content_fingerprint(&first), content_fingerprint(&second_run), "不同执行 ID 不应被当成重复");
    }

    #[test]
    fn execution_from_unreliable_source_drops_exit_code() {
        let mut event = ev("bridge", "1", "bash", "cargo test", &[], 1000);
        event.execution = Some(ExecutionEvidence {
            id: "call-1".into(),
            command: "cargo test".into(),
            exit_code: Some(1),
            result_source: "guess".into(),
            ..Default::default()
        });
        let exec = event.sanitize().unwrap().execution.unwrap();
        assert_eq!(exec.result_source, "unknown");
        assert_eq!(exec.exit_code, None);
        assert_eq!(exec.id, "call-1");
    }

    #[test]
    fn execution_without_command_is_dropped() {
        let mut event = ev("bridge", "1", "bash", "cargo test", &[], 1000);
        event.execution = Some(ExecutionEvidence {
            id: "call-1".into(),
            command: "  ".into(),
            exit_code: Some(0),
            result_source: "transcript".into(),
            ..Default::default()
        });
        assert!(event.sanitize().unwrap().execution.is_none());
    }

    #[test]
    fn execution_timestamps_are_normalized_and_filled() {
        let mut event = ev("bridge", "1", "bash", "cargo test", &[], 1000);
        event.execution = Some(ExecutionEvidence {
            id: "call-1".into(),
            command: "cargo test".into(),
            started_at: 0,
            ended_at: 1_700_000_000_000,
            exit_code: Some(0),
            result_source: "transcript".into(),
            ..Default::default()
        });
        let exec = event.sanitize().unwrap().execution.unwrap();
        assert_eq!(exec.ended_at, 1_700_000_000);
        assert_eq!(exec.started_at, 1_700_000_000);
    }
}
