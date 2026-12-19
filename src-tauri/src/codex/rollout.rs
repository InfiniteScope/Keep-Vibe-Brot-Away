//! Read turn metadata, emitting events only for the selected repository. A rollout's
//! mtime can stay at creation time on Windows until Codex closes its handle.
//! Use byte offsets and record timestamps. Never retain prompts or replies.
use super::*;
use crate::agent::Position;
use crate::events::SCHEMA;
use serde_json::value::RawValue;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};

const MAX_LINE: u64 = 512 * 1024;
const WINDOW: u64 = 2 * 1024 * 1024;
const FRESH_MS: i64 = 120_000;
const RECENT_MS: i64 = 86_400_000;

records! { input
    struct Envelope<'a> { timestamp: &'a str, r#type: &'a str, #[serde(borrow)] payload: &'a RawValue }
    // A subagent's object-valued source deliberately fails this string-only header.
    struct Header<'a> { id: &'a str, cwd: String, #[serde(rename = "source")] _source: Option<&'a str> }
    struct Context<'a> { turn_id: &'a str, cwd: String }
    struct Lifecycle<'a> { r#type: &'a str, turn_id: &'a str }
}

impl Envelope<'_> {
    queries! { time(&self) -> Option<i64> = Some(chrono::DateTime::parse_from_rfc3339(self.timestamp).ok()?.timestamp_millis()); }

    fn lifecycle(&self) -> Option<Lifecycle<'_>> {
        (self.r#type == "event_msg").then_some(())?;
        serde_json::from_str(self.payload.get()).ok()
    }
}

queries! { identity(id: &str) -> Option<String> = uuid::Uuid::parse_str(id).ok().map(|_| short_id(id, 24)); }

// Derive a display label lexically. Do not resolve or touch a foreign path.
fn folder_name(cwd: &str) -> Option<String> {
    let name = cwd.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next()?;
    let unsafe_char = |c: char| c.is_control() || matches!(c,':'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}');
    return_if!(matches!(name, "" | "." | "..") || name.contains(unsafe_char), None);
    Some(name.chars().take(128).collect())
}

fn header(line: &[u8], batch: &Batch<'_>) -> Option<Box<Session>> {
    let record: Envelope = serde_json::from_slice(line).ok()?;
    (record.r#type == "session_meta").then_some(())?;
    let meta: Header = serde_json::from_str(record.payload.get()).ok()?;
    let header_matches = same_root(&meta.cwd, batch.project);
    (header_matches || batch.show_all).then_some(())?;
    Some(Box::new(Session { id: identity(meta.id)?, header_matches, ..Default::default() }))
}

impl SessionStatus {
    // Sec-resolution quiet spans agree with the event clock. Preserve ms for
    // boundary ordering. No content or command is needed to extend a span.
    fn touch(&mut self, ms: i64) {
        let now = ms / 1000;
        self.active_since = if now - self.last_activity_at >= QUIET { now } else { now.min(self.active_since) };
        self.last_activity_at = now;
        self.updated_ms = ms;
    }

    fn publish(&mut self, batch: &mut Batch<'_>, end: Option<&str>) {
        return_if!(!self.linked || batch.now - self.updated_ms > FRESH_MS);
        let start = (!self.published).then_some(("turn.started", self.started_at));
        for (kind, ts) in start.into_iter().chain(end.map(|k| (k, self.last_activity_at))) {
            let id = short_id(format!("{}/{}/{kind}", self.key, self.id), 32);
            let (session_id, event_type, project_path) = (self.key.clone(), kind.into(), batch.project.into());
            let (schema, emitter) = (SCHEMA.into(), EMITTER.into());
            let mut event = NormalizedEvent { schema, emitter, session_id, project_path, id, event_type, ts, ..Default::default() };
            event.excerpt.active_since = (self.active_since < ts).then_some(self.active_since);
            batch.events.push(event);
        }
        self.published = true;
    }
}

records! {runtime pub(super) struct Session {
    id: String, header_matches: bool, turn: Option<SessionStatus>, finished: Option<SessionStatus>,
} }

impl Session {
    fn observe(&mut self, line: &[u8], batch: &mut Batch<'_>) -> Option<()> {
        let record: Envelope = serde_json::from_slice(line).ok()?;
        let ms = record.time().filter(|ms| (1..=batch.now + 5_000).contains(ms))?;
        if record.r#type == "turn_context" {
            let scoped = serde_json::from_str::<Context>(record.payload.get()).ok().and_then(|ctx| {
                let linked = self.header_matches && same_root(&ctx.cwd, batch.project);
                (linked || batch.show_all).then_some((ctx, linked))
            });
            let Some((ctx, linked)) = scoped else {
                self.turn = None;
                return None;
            };
            return self.begin(ctx.turn_id, ms, Some(linked), (batch.show_names && !linked).then(|| folder_name(&ctx.cwd)).flatten());
        }
        if let Some(ev) = record.lifecycle() {
            match ev.r#type {
                "task_started" => return self.begin(ev.turn_id, ms, None, None),
                "task_complete" => return self.finish(ev.turn_id, ms, Phase::Ended, batch),
                "turn_aborted" => return self.finish(ev.turn_id, ms, Phase::Interrupted, batch),
                _ => {}
            }
        }
        if matches!(record.r#type, "event_msg" | "response_item" | "token_usage_record") {
            let turn = self.turn.as_mut()?;
            turn.touch(ms.max(turn.updated_ms));
        }
        Some(())
    }

    fn begin(&mut self, id: &str, ms: i64, linked: Option<bool>, project_name: Option<String>) -> Option<()> {
        let Some(id) = identity(id) else {
            self.turn = None;
            return None;
        };
        return_if!(self.finished.as_ref().is_some_and(|row| row.id == id || ms < row.updated_ms), None);
        if self.turn.as_ref().is_none_or(|t| t.id != id) {
            let (key, started_at) = (self.id.clone(), ms / 1000);
            self.turn = Some(SessionStatus { key, id, started_ms: ms, started_at, active_since: started_at, ..Default::default() });
        }
        let t = self.turn.as_mut()?;
        t.touch(ms.max(t.updated_ms));
        // Waiting means no context yet. A second context can only narrow access.
        when!(let Some(linked) = linked.filter(|&l| !l || t.phase == Phase::Waiting) =>
            (t.phase, t.linked, t.project_name) = (Phase::Active, linked, project_name));
        Some(())
    }

    fn finish(&mut self, id: &str, ms: i64, phase: Phase, batch: &mut Batch<'_>) -> Option<()> {
        let id = identity(id)?;
        let mut t = self.turn.take_if(|t| t.id == id && ms >= t.started_ms)?;
        return_if!(t.phase == Phase::Waiting, None);
        t.touch(ms);
        t.phase = phase;
        when!(ms >= batch.since => t.publish(batch, Some(if phase == Phase::Ended { "turn.ended" } else { "turn.aborted" })));
        self.finished = Some(t);
        Some(())
    }

    fn report(&mut self, batch: &mut Batch<'_>) {
        let running = self.turn.is_some();
        let Some(t) = self.turn.as_mut().or(self.finished.as_mut()) else { return };
        let age = batch.now - t.updated_ms;
        return_if!(age > RECENT_MS && (running || t.updated_ms < batch.since) || t.phase == Phase::Waiting);
        if running {
            t.phase = if age <= FRESH_MS { Phase::Active } else { Phase::Quiet };
            t.publish(batch, None);
        }
        batch.activity.sessions.push(t.clone());
    }
}

records! { runtime pub(super) struct Batch<'a> {
    pub connection: super::Connection,
    pub complete:bool,
    pub project: &'a str, pub show_all: bool, pub show_names: bool,
    pub since: i64, pub now: i64,
    pub activity: Activity, pub events: Vec<NormalizedEvent>,
} }

impl Batch<'_> {
    pub fn summarize(&mut self) {
        let rows = &mut self.activity.sessions;
        // Rollout copies may overlap. Terminal records win timestamp ties.
        rows.sort_by_key(|s| std::cmp::Reverse((s.updated_ms, s.started_at, matches!(s.phase, Phase::Ended | Phase::Interrupted))));
        let mut seen = HashSet::new();
        rows.retain(|s| seen.insert(s.key.clone()));
        let linked = rows.iter().filter(|s| s.linked && (matches!(s.phase, Phase::Active | Phase::Quiet) || s.updated_ms >= self.since));
        if let Some(latest) = linked.max_by_key(|s| (s.phase == Phase::Active, s.updated_ms)) {
            self.activity.phase = latest.phase;
            self.activity.last_activity_at = Some(latest.last_activity_at);
        }
        // Recent history is status-only, including after restarting the app.
        // Keep a just-finished turn beside live rows for ten minutes.
        let age = |s: &SessionStatus| self.now / 1000 - s.last_activity_at;
        rows.retain(|s| age(s) <= RECENT_MS / 1000);
        let past = |s: &SessionStatus| matches!(s.phase, Phase::Ended | Phase::Interrupted) && (s.updated_ms < self.since || age(s) > 600);
        rows.sort_by_key(|s| (past(s), !s.linked, s.started_at));
        self.activity.recent = rows.split_off(rows.partition_point(|s| !past(s)));
        self.activity.recent.sort_by_key(|s| std::cmp::Reverse(s.updated_ms));
    }
}

pub(super) enum Cursor {
    New,
    Other,
    Matched { pos: Position, session: Box<Session> },
}

// Find the last task start even when an open turn has produced many megabytes.
// Search backwards a window at a time, then read the matching turn forwards.
// No complete historical turn is delivered. Overlap covers split JSON lines.
fn resume_at(file: &mut File, header_end: u64, size: u64, since: i64) -> io::Result<u64> {
    let (mut end, mut buf) = (size, Vec::new());
    while end - header_end > WINDOW {
        let start = end - WINDOW;
        file.seek(SeekFrom::Start(start))?;
        let len = (size - start).min(WINDOW + MAX_LINE) as usize;
        buf.resize(len, 0);
        file.read_exact(&mut buf)?;
        // Scan from the tail. The first and last fragments may straddle windows.
        let mut next = start + len as u64 + 1;
        for line in buf.rsplit(|b| *b == b'\n') {
            let pos = next;
            next -= line.len() as u64 + 1;
            if next <= start || next > end || pos > start + len as u64 || line.len() as u64 >= MAX_LINE {
                continue;
            }
            let Ok(row) = serde_json::from_slice::<Envelope>(line) else { continue };
            match row.lifecycle().map(|event| event.r#type) {
                Some("task_started") => return Ok(next),
                Some("task_complete" | "turn_aborted") if row.time().is_some_and(|t| t < since) => return Ok(pos),
                _ => {}
            }
        }
        end = start;
    }
    Ok(header_end)
}

impl Cursor {
    pub fn is_linked(&self) -> bool {
        matches!(self, Self::Matched { session, .. } if session.header_matches
            && session.turn.as_ref().is_some_and(|turn| turn.linked)
            && session.finished.as_ref().is_none_or(|status| status.linked))
    }

    pub fn poll(&mut self, path: &Path, size: u64, batch: &mut Batch<'_>) -> io::Result<()> {
        match self {
            Self::Other => return Ok(()),
            Self::Matched { pos, session } if pos.offset == size => {
                session.report(batch);
                return Ok(());
            }
            Self::Matched { pos, .. } if pos.offset > size => *self = Self::New,
            _ => {}
        }
        let mut file = File::open(path)?;
        if matches!(self, Self::New) {
            let mut line = Vec::new();
            let len = BufReader::new((&mut file).take(size.min(MAX_LINE))).read_until(b'\n', &mut line)? as u64;
            return_if!(len < MAX_LINE && !line.ends_with(b"\n"), Ok(())); // Incomplete header
            *self = match header(&line, batch).filter(|_| line.ends_with(b"\n")) {
                Some(session) => {
                    let offset = resume_at(&mut file, len, size, batch.since - RECENT_MS)?;
                    Self::Matched { pos: Position { offset, skipping: false }, session }
                }
                None => Self::Other,
            };
        }
        let Self::Matched { pos, session } = self else { return Ok(()) };
        pos.visit(file, size, MAX_LINE, None, |row| _ = session.observe(row, batch))?;
        session.report(batch);
        Ok(())
    }
}
