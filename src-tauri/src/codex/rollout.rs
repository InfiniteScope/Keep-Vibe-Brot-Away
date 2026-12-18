//! Read turn metadata, emitting events only for the selected repository. A rollout's
//! mtime can stay at creation time on Windows until Codex closes its handle.
//! Use byte offsets and record timestamps. Never retain prompts or replies.
use super::{same_root, Activity, Phase, SessionStatus, EMITTER};
use crate::events::{NormalizedEvent, SCHEMA};
use serde::Deserialize;
use serde_json::value::RawValue;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

const MAX_LINE: u64 = 512 * 1024;
const WINDOW: u64 = 2 * 1024 * 1024;
const FRESH_MS: i64 = 120_000;
const RECENT_MS: i64 = 86_400_000;

#[derive(Deserialize)]
struct Envelope<'a> {
    timestamp: &'a str,
    #[serde(rename = "type")]
    kind: &'a str,
    #[serde(borrow)]
    payload: &'a RawValue,
}

#[derive(Deserialize)]
struct Header<'a> {
    id: &'a str,
    cwd: String,
    // Subagents have an object-valued source, not a primary session.
    #[serde(rename = "source")]
    _source: Option<&'a str>,
}

#[derive(Deserialize)]
struct Context<'a> {
    turn_id: &'a str,
    cwd: String,
}

#[derive(Deserialize)]
struct Lifecycle<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    turn_id: &'a str,
}

fn identity(id: &str) -> Option<String> {
    uuid::Uuid::parse_str(id).ok()?;
    Some(blake3::hash(id.as_bytes()).to_hex()[..24].to_owned())
}

// Derive a display label lexically. Do not resolve or touch a foreign path.
fn folder_name(cwd: &str) -> Option<String> {
    let name = cwd
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()?;
    if matches!(name, "" | "." | "..")
        || name.contains(':')
        || name.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
    {
        return None;
    }
    Some(name.chars().take(128).collect())
}

fn header(line: &[u8], batch: &Batch<'_>) -> Option<(String, bool)> {
    let record: Envelope = serde_json::from_slice(line).ok()?;
    if record.kind != "session_meta" {
        return None;
    }
    let meta: Header = serde_json::from_str(record.payload.get()).ok()?;
    let linked = same_root(&meta.cwd, batch.project);
    if !linked && !batch.show_all {
        return None;
    }
    Some((identity(meta.id)?, linked))
}

struct Turn {
    id: String,
    started: i64,
    last: i64,
    // None until a turn context arrives, false for status-only sessions.
    linked: Option<bool>,
    project_name: Option<String>,
    published: bool,
}

impl Turn {
    fn event(&self, session: &str, project: &str, kind: &str, ms: i64) -> NormalizedEvent {
        let key = format!("{session}/{}/{kind}", self.id);
        NormalizedEvent {
            schema: SCHEMA.to_owned(),
            emitter: EMITTER.to_owned(),
            id: blake3::hash(key.as_bytes()).to_hex()[..32].to_owned(),
            project_path: project.to_owned(),
            session_id: session.to_owned(),
            event_type: kind.to_owned(),
            ts: ms / 1000,
            ..Default::default()
        }
    }
}

pub(super) struct Session {
    id: String,
    header_matches: bool,
    turn: Option<Turn>,
    finished: Option<(String, i64, SessionStatus)>,
}

impl Session {
    fn observe(&mut self, line: &[u8], batch: &mut Batch<'_>) {
        let Ok(record) = serde_json::from_slice::<Envelope>(line) else {
            return;
        };
        let Ok(time) = chrono::DateTime::parse_from_rfc3339(record.timestamp) else {
            return;
        };
        let ms = time.timestamp_millis();
        if ms <= 0 || ms > batch.now + 5_000 {
            return;
        }

        if record.kind == "turn_context" {
            let Ok(ctx) = serde_json::from_str::<Context>(record.payload.get()) else {
                self.turn = None;
                return;
            };
            let linked = self.header_matches && same_root(&ctx.cwd, batch.project);
            if !linked && !batch.show_all {
                self.turn = None;
                return;
            }
            // A repeated context after compaction is not a new turn. For
            // older formats with no task_started, use the first context.
            let name = if batch.show_names && !linked {
                folder_name(&ctx.cwd)
            } else {
                None
            };
            self.begin(ctx.turn_id, ms, Some(linked), name);
            return;
        }
        if record.kind == "event_msg" {
            if let Ok(ev) = serde_json::from_str::<Lifecycle>(record.payload.get()) {
                match ev.kind {
                    "task_started" => return self.begin(ev.turn_id, ms, None, None),
                    "task_complete" => return self.finish(ev.turn_id, ms, Phase::Ended, batch),
                    "turn_aborted" => {
                        return self.finish(ev.turn_id, ms, Phase::Interrupted, batch)
                    }
                    _ => {}
                }
            }
        }
        // Non-lifecycle payloads are opaque. Only the envelope timestamp of a
        // known live record can renew activity, and only inside a matched turn.
        if matches!(
            record.kind,
            "event_msg" | "response_item" | "token_usage_record"
        ) {
            if let Some(turn) = &mut self.turn {
                turn.last = turn.last.max(ms);
            }
        }
    }

    fn begin(&mut self, id: &str, ms: i64, linked: Option<bool>, project_name: Option<String>) {
        let Some(id) = identity(id) else {
            self.turn = None;
            return;
        };
        if self
            .finished
            .as_ref()
            .is_some_and(|(old, end, _)| *old == id || ms < *end)
        {
            return;
        }
        if let Some(turn) = self.turn.as_mut().filter(|t| t.id == id) {
            // A context change can narrow but never expand this turn's scope.
            if turn.linked != Some(false) {
                turn.linked = linked.or(turn.linked);
            }
            if linked == Some(false) {
                turn.project_name = project_name;
            }
            turn.last = turn.last.max(ms);
        } else {
            self.turn = Some(Turn {
                id,
                started: ms,
                last: ms,
                linked,
                project_name,
                published: false,
            });
        }
    }

    fn publish_start(&mut self, batch: &mut Batch<'_>) {
        if let Some(turn) = &mut self.turn {
            if turn.linked == Some(true) && !turn.published && batch.now - turn.last <= FRESH_MS {
                batch.events.push(turn.event(
                    &self.id,
                    batch.project,
                    "turn.started",
                    turn.started,
                ));
                turn.published = true;
            }
        }
    }

    fn finish(&mut self, id: &str, ms: i64, phase: Phase, batch: &mut Batch<'_>) {
        let Some(id) = identity(id) else { return };
        let Some(turn) = self.turn.as_mut().filter(|t| t.id == id && ms >= t.started) else {
            return;
        };
        let Some(linked) = turn.linked else {
            self.turn = None;
            return;
        };
        let status = SessionStatus {
            key: self.id.clone(),
            updated_ms: ms,
            linked,
            project_name: turn.project_name.clone(),
            phase,
            started_at: turn.started / 1000,
            last_activity_at: ms / 1000,
        };
        if linked && ms >= batch.since && batch.now - ms <= FRESH_MS {
            turn.last = ms;
            self.publish_start(batch);
            let kind = if phase == Phase::Ended {
                "turn.ended"
            } else {
                "turn.aborted"
            };
            if let Some(open) = &self.turn {
                batch
                    .events
                    .push(open.event(&self.id, batch.project, kind, ms));
            }
        }
        self.finished = Some((id, ms, status));
        self.turn = None;
    }

    fn report(&mut self, batch: &mut Batch<'_>) {
        self.publish_start(batch);
        if let Some(turn) = self.turn.as_ref() {
            let Some(linked) = turn.linked else { return };
            // Don't label abandoned historical rollouts as open sessions.
            if batch.now - turn.last > RECENT_MS {
                return;
            }
            let phase = if batch.now - turn.last <= FRESH_MS {
                Phase::Active
            } else {
                Phase::Quiet
            };
            batch.report(SessionStatus {
                key: self.id.clone(),
                updated_ms: turn.last,
                linked,
                project_name: turn.project_name.clone(),
                phase,
                started_at: turn.started / 1000,
                last_activity_at: turn.last / 1000,
            });
        } else if let Some((_, ms, status)) = &self.finished {
            if *ms >= batch.since || batch.now - *ms <= RECENT_MS {
                batch.report(status.clone());
            }
        }
    }
}

pub(super) struct Batch<'a> {
    pub project: &'a str,
    pub show_all: bool,
    pub show_names: bool,
    pub since: i64,
    pub now: i64,
    pub activity: Activity,
    pub events: Vec<NormalizedEvent>,
}

impl Batch<'_> {
    fn report(&mut self, row: SessionStatus) {
        if let Some(prev) = self.activity.sessions.iter_mut().find(|s| s.key == row.key) {
            // On equal timestamps a stale copy cannot reopen a completed turn.
            let order = |s: &SessionStatus| {
                (
                    s.updated_ms,
                    s.started_at,
                    matches!(s.phase, Phase::Ended | Phase::Interrupted),
                )
            };
            if order(&row) > order(prev) {
                *prev = row;
            }
        } else {
            self.activity.sessions.push(row);
        }
    }

    pub fn summarize(&mut self) {
        let rows = &mut self.activity.sessions;
        if let Some(latest) = rows
            .iter()
            .filter(|s| {
                s.linked
                    && (matches!(s.phase, Phase::Active | Phase::Quiet)
                        || s.updated_ms >= self.since)
            })
            .max_by_key(|s| (s.phase == Phase::Active, s.updated_ms))
        {
            self.activity.phase = latest.phase;
            self.activity.last_activity_at = Some(latest.last_activity_at);
        }
        // Recent history is status-only, including after restarting the app.
        // Keep a just-finished turn beside live rows for ten minutes.
        let age = |s: &SessionStatus| self.now / 1000 - s.last_activity_at;
        rows.retain(|s| age(s) <= RECENT_MS / 1000);
        let past = |s: &SessionStatus| {
            matches!(s.phase, Phase::Ended | Phase::Interrupted)
                && (s.updated_ms < self.since || age(s) > 600)
        };
        rows.sort_by_key(|s| (past(s), !s.linked, s.started_at));
        let split = rows.partition_point(|s| !past(s));
        self.activity.recent = rows.split_off(split);
        self.activity
            .recent
            .sort_by_key(|s| std::cmp::Reverse(s.updated_ms));
    }
}

pub(super) enum Cursor {
    New,
    Other,
    Matched { offset: u64, session: Box<Session> },
}

// Find the last task start even when an open turn has produced many megabytes.
// Search backwards a window at a time, then read the matching turn forwards.
// No complete historical turn is delivered. Overlap covers split JSON lines.
fn resume_at(file: &mut File, header_end: u64, size: u64, since: i64) -> io::Result<u64> {
    let mut end = size;
    let mut buf = Vec::new();
    while end - header_end > WINDOW {
        let start = end - WINDOW;
        file.seek(SeekFrom::Start(start))?;
        let len = (size - start).min(WINDOW + MAX_LINE) as usize;
        buf.resize(len, 0);
        file.read_exact(&mut buf)?;
        let mut pos = start;
        let mut anchor = None;
        for line in buf.split_inclusive(|b| *b == b'\n') {
            let at = pos;
            pos += line.len() as u64;
            if at == start || at > end || !line.ends_with(b"\n") || line.len() as u64 > MAX_LINE {
                continue;
            }
            let Ok(row) = serde_json::from_slice::<Envelope>(line) else {
                continue;
            };
            // Context records can recur after compaction, in a different
            // window from the original start. Stopping at one would change
            // the displayed start time every time the app restarted.
            if row.kind == "event_msg" {
                let Ok(ev) = serde_json::from_str::<Lifecycle>(row.payload.get()) else {
                    continue;
                };
                if ev.kind == "task_started" {
                    anchor = Some(at);
                } else if matches!(ev.kind, "task_complete" | "turn_aborted")
                    && chrono::DateTime::parse_from_rfc3339(row.timestamp)
                        .is_ok_and(|ts| ts.timestamp_millis() < since)
                {
                    anchor = Some(pos);
                }
            }
        }
        if let Some(at) = anchor {
            return Ok(at);
        }
        end = start;
    }
    Ok(header_end)
}

impl Cursor {
    pub fn is_linked(&self) -> bool {
        matches!(self, Self::Matched { session, .. } if session.header_matches
            && session.turn.as_ref().is_some_and(|turn| turn.linked == Some(true))
            && session.finished.as_ref().is_none_or(|(_, _, status)| status.linked))
    }

    pub fn poll(&mut self, path: &Path, size: u64, batch: &mut Batch<'_>) -> io::Result<()> {
        if matches!(self, Self::Matched { offset, .. } if size < *offset) {
            *self = Self::New;
        }
        if let Self::Matched { offset, session } = self {
            if *offset == size {
                session.report(batch);
                return Ok(());
            }
        }
        if matches!(self, Self::Other) {
            return Ok(());
        }

        let mut file = File::open(path)?;
        let mut line = Vec::new();
        if matches!(self, Self::New) {
            let mut reader = BufReader::new((&mut file).take(size));
            let len = (&mut reader).take(MAX_LINE).read_until(b'\n', &mut line)?;
            if line.last() != Some(&b'\n') && (len as u64) < MAX_LINE {
                return Ok(()); // The first line is still being written.
            }
            let Some((id, header_matches)) = header(&line, batch) else {
                *self = Self::Other;
                return Ok(());
            };
            *self = Self::Matched {
                offset: resume_at(&mut file, len as u64, size, batch.since - RECENT_MS)?,
                session: Box::new(Session {
                    id,
                    header_matches,
                    turn: None,
                    finished: None,
                }),
            };
        }
        let Self::Matched { offset, session } = self else {
            return Ok(());
        };
        file.seek(SeekFrom::Start(*offset))?;
        let mut reader = BufReader::new(file.take(size - *offset));
        loop {
            line.clear();
            let len = (&mut reader).take(MAX_LINE).read_until(b'\n', &mut line)? as u64;
            if len == 0 {
                break;
            }
            if line.last() != Some(&b'\n') {
                if len == MAX_LINE {
                    *offset += len + reader.skip_until(b'\n')? as u64;
                    continue;
                }
                break; // Retry the entire partial record on the next poll.
            }
            *offset += len;
            session.observe(&line, batch);
        }
        session.report(batch);
        Ok(())
    }
}
