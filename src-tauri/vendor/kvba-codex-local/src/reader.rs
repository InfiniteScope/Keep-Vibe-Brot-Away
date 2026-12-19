//! A byte cursor for append-only JSONL files. A partial line never advances
//! the cursor. Once a line is oversized, discard its suffix through the next
//! newline, including when that newline arrives in a later poll.
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};

pub(super) struct Position {
    pub offset: u64,
    pub skipping: bool,
}

impl Position {
    pub fn visit(&mut self, mut file: File, end: u64, max_line: u64, mut read: impl FnMut(&[u8])) -> io::Result<bool> {
        let start = file.seek(SeekFrom::Start(self.offset))?;
        let mut reader = BufReader::new(file.take(end.saturating_sub(start)));
        let mut line = Vec::new();
        while self.offset < end {
            line.clear();
            let len = (&mut reader).take(max_line).read_until(b'\n', &mut line)? as u64;
            let complete = line.ends_with(b"\n");
            if !complete && len < max_line {
                return Ok(false);
            }
            self.offset += len;
            if complete && !self.skipping {
                read(&line);
            }
            self.skipping = !complete;
        }
        Ok(!self.skipping)
    }
}
