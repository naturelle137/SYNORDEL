//! The newest lines of the system log. Core keeps the log in a ring of bytes;
//! this reads what is new when somebody asks and keeps the end of it as lines.

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_rt::Error;

use crate::platform::Platform;

/// More lines are never shown.
const LINES: usize = 1000;
/// Core copies with interrupts off, so not everything at once.
const CHUNK: usize = 4096;
/// Room in an answer; a message has 64 KiB.
const ANSWER: usize = 48 * 1024;
/// Longer ones are cut: control over the length belongs to other components.
const LINE_LIMIT: usize = 1200;

#[derive(Default)]
pub struct Journal {
    offset: u64,
    lines: VecDeque<String>,
    /// Start of a line whose end was not there yet.
    open: Vec<u8>,
}

impl Journal {
    /// The last `count` lines, oldest first.
    pub fn tail(&mut self, platform: &dyn Platform, count: usize) -> Result<Vec<String>, Error> {
        let mut chunk = [0; CHUNK];
        // One round through the whole ring at most: others may write faster
        // than this reads.
        for _ in 0..80 {
            let count = platform.read_log(&mut chunk, &mut self.offset)?;
            self.push(&chunk[..count]);
            if count < CHUNK {
                break;
            }
        }
        let mut room = ANSWER;
        let mut first = self.lines.len();
        while first > 0 && self.lines.len() - first < count {
            // Every string has a length in front.
            let Some(rest) = room.checked_sub(self.lines[first - 1].len() + 4) else {
                break;
            };
            room = rest;
            first -= 1;
        }
        Ok(self.lines.range(first..).cloned().collect())
    }

    fn push(&mut self, bytes: &[u8]) {
        for part in bytes.split_inclusive(|&byte| byte == b'\n') {
            let (text, complete) = match part.split_last() {
                Some((b'\n', text)) => (text, true),
                _ => (part, false),
            };
            let room = LINE_LIMIT.saturating_sub(self.open.len());
            self.open.extend_from_slice(&text[..text.len().min(room)]);
            if complete {
                let line = String::from_utf8_lossy(&self.open).into_owned();
                self.open.clear();
                if self.lines.len() == LINES {
                    self.lines.pop_front();
                }
                self.lines.push_back(line);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use alloc::format;

    use super::*;

    #[test]
    fn lines_are_joined_cut_and_bounded() {
        let mut journal = Journal::default();
        journal.push(b"first\nsec");
        journal.push(b"ond\n\nx");
        assert_eq!(journal.lines, ["first", "second", ""]);
        journal.push(&[b'y'; 5000]);
        journal.push(b"\n");
        assert_eq!(journal.lines[3].len(), LINE_LIMIT);
        for index in 0..2 * LINES {
            journal.push(format!("{index}\n").as_bytes());
        }
        assert_eq!(journal.lines.len(), LINES);
        assert_eq!(journal.lines[LINES - 1], format!("{}", 2 * LINES - 1));
    }
}
