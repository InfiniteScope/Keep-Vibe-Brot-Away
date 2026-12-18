//! Shared wire format and incremental JSONL input for the desktop and native adapters.
//! Compiled by each crate so the standalone watcher never links the desktop runtime.
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};

// Apply a single conditional effect. Bindings stay local to the selected arm.
// Unlike return_if! this convention is for effects, not control flow.
#[macro_export]
macro_rules! when {
    (let $pat:pat = $expr:expr => $action:expr) => {
        if let $pat = $expr {
            $action;
        }
    };
    ($condition:expr => $action:expr) => {
        if $condition {
            $action;
        }
    };
}

// Guard clauses share the same early-return convention for commands, options and verdicts.
#[macro_export]
macro_rules! return_if {
    (let $pat:pat = $expr:expr, $value:expr $(,)?) => {
        if let $pat = $expr {return $value;}
    };
    ($condition:expr $(, $value:expr)? $(,)?) => {
        if $condition { return $($value)?; }
    };
}

macro_rules! wire {
    ($codec:path; $($record:item)+) => {
        $(#[derive(Default, $codec)] #[serde(rename_all = "camelCase")] $record)+
    };
}

wire! { serde::Deserialize;
    #[derive(Debug, Clone, serde::Serialize)] #[serde(default)]
    pub struct EndpointInfo { pub port: u16, pub hello_token: String, pub event_token: String }
}

#[derive(Default)]
pub struct Position {
    pub offset: u64,
    pub skipping: bool,
}

impl Position {
    /// Only a newline commits a record. An oversized line is consumed in chunks,
    /// with its trailing fragment still ignored if it arrives in a later poll.
    /// Optional batch limits apply after a whole record, preserving the last line.
    pub fn visit(
        &mut self, mut file: File, end: u64, max_line: u64, batch: Option<(usize, u64)>, mut read: impl FnMut(&[u8]),
    ) -> io::Result<()> {
        let start = file.seek(SeekFrom::Start(self.offset))?;
        let mut reader = BufReader::new(file.take(end.saturating_sub(start)));
        let (records, bytes) = batch.unwrap_or((usize::MAX, u64::MAX));
        let mut line = Vec::new();
        for _ in 0..records {
            line.clear();
            let len = (&mut reader).take(max_line).read_until(b'\n', &mut line)? as u64;
            let complete = line.ends_with(b"\n");
            return_if!(!complete && len < max_line, Ok(()));
            self.offset += len;
            when!(complete && !self.skipping => read(&line));
            self.skipping = !complete;
            return_if!(self.offset - start > bytes, Ok(()));
        }
        Ok(())
    }
}
