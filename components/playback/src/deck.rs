//! What is in the player: where it is, whether it plays, and the samples that
//! wait to be heard. Knows nothing of decoder and mixer.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use synordel_contracts::media::playback::{Status, Trouble};

/// Bytes of a frame.
pub const FRAME: usize = 4;
/// Frames that are decoded before they are heard, ten seconds: longer than a
/// decoder needs to come back.
pub const AHEAD: u64 = 480_000;

pub struct Deck {
    pub status: Status,
    pub trouble: Trouble,
    /// Frames heard.
    pub position: u64,
    /// Length of the piece.
    pub frames: u64,
    /// Changes when the stream to the mixer has to begin again.
    pub run: u64,
    /// Changes when samples on their way from the decoder are of no use.
    pub epoch: u64,
    /// Samples from `position` on.
    queue: VecDeque<u8>,
}

impl Default for Deck {
    fn default() -> Deck {
        Deck {
            status: Status::Empty,
            trouble: Trouble::Nothing,
            position: 0,
            frames: 0,
            run: 0,
            epoch: 0,
            queue: VecDeque::new(),
        }
    }
}

impl Deck {
    /// Another piece, or none yet.
    pub fn insert(&mut self, frames: u64, from: u64, play: bool) {
        self.queue.clear();
        self.frames = frames;
        self.position = from.min(frames.saturating_sub(1));
        self.status = if play {
            Status::Playing
        } else {
            Status::Paused
        };
        self.trouble = Trouble::Nothing;
        self.run += 1;
        self.epoch += 1;
    }

    pub fn fail(&mut self, trouble: Trouble) {
        self.queue.clear();
        self.status = Status::Failed;
        self.trouble = trouble;
        self.run += 1;
        self.epoch += 1;
    }

    /// True if something is different now.
    pub fn pause(&mut self) -> bool {
        if self.status != Status::Playing {
            return false;
        }
        self.status = Status::Paused;
        self.run += 1;
        true
    }

    pub fn resume(&mut self) -> bool {
        match self.status {
            Status::Paused => {}
            Status::Ended => {
                self.queue.clear();
                self.position = 0;
                self.epoch += 1;
            }
            // The device may be there now.
            Status::Failed if self.trouble == Trouble::NoDevice => {
                self.trouble = Trouble::Nothing;
                self.epoch += 1;
            }
            _ => return false,
        }
        self.status = Status::Playing;
        self.run += 1;
        true
    }

    pub fn seek(&mut self, frame: u64) -> bool {
        if matches!(self.status, Status::Empty | Status::Failed) {
            return false;
        }
        let frame = frame.min(self.frames.saturating_sub(1));
        let skipped = frame
            .checked_sub(self.position)
            .and_then(|ahead| usize::try_from(ahead).ok())
            .filter(|ahead| *ahead * FRAME <= self.queue.len());
        match skipped {
            Some(ahead) => {
                self.queue.drain(..ahead * FRAME);
            }
            None => {
                self.queue.clear();
                self.epoch += 1;
            }
        }
        self.position = frame;
        if self.status == Status::Ended {
            self.status = Status::Paused;
        }
        self.run += 1;
        true
    }

    /// First frame the decoder has to give next, if more is wanted.
    pub fn wanted(&self) -> Option<u64> {
        if matches!(self.status, Status::Empty | Status::Failed | Status::Ended) {
            return None;
        }
        let end = self.queued_end();
        (end < self.frames && end < self.position + AHEAD).then_some(end)
    }

    /// Takes what the decoder has given for [`Deck::wanted`]. None at all: the
    /// piece is shorter than it said.
    pub fn take(&mut self, pcm: &[u8]) {
        let whole = pcm.len() - pcm.len() % FRAME;
        if whole == 0 {
            self.frames = self.queued_end();
        }
        self.queue.extend(&pcm[..whole]);
    }

    /// Frame behind the last one that waits.
    pub fn queued_end(&self) -> u64 {
        self.position + (self.queue.len() / FRAME) as u64
    }

    /// At most `count` frames from `from` on, for the mixer.
    pub fn samples(&self, from: u64, count: u64) -> Vec<u8> {
        let skip = usize::try_from(from.saturating_sub(self.position)).unwrap_or(usize::MAX);
        let start = skip.saturating_mul(FRAME).min(self.queue.len());
        let length = (count as usize * FRAME).min(self.queue.len() - start);
        self.queue.range(start..start + length).copied().collect()
    }

    /// Everything up to `position` has been heard.
    pub fn heard(&mut self, position: u64) {
        let position = position.clamp(self.position, self.queued_end());
        let gone = (position - self.position) as usize * FRAME;
        self.queue.drain(..gone);
        self.position = position;
    }

    /// Ends the piece if everything of it has been heard.
    pub fn finish(&mut self) -> bool {
        if self.status != Status::Playing || self.position < self.frames {
            return false;
        }
        self.status = Status::Ended;
        self.run += 1;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(from: u64, count: u64) -> Vec<u8> {
        (from..from + count)
            .flat_map(|n| (n as u32).to_le_bytes())
            .collect()
    }

    fn filled(length: u64) -> Deck {
        let mut deck = Deck::default();
        deck.insert(length, 0, true);
        while let Some(from) = deck.wanted() {
            let count = 48_000.min(length - from);
            deck.take(&frames(from, count));
        }
        deck
    }

    #[test]
    fn samples_wait_ten_seconds_ahead_and_leave_when_heard() {
        let mut deck = filled(960_000);
        assert_eq!(deck.queued_end(), AHEAD);
        assert_eq!(deck.samples(10, 2), frames(10, 2));
        deck.heard(100_000);
        assert_eq!(deck.wanted(), Some(AHEAD));
        assert_eq!(deck.samples(100_000, 1), frames(100_000, 1));
        // What was never there is not heard.
        deck.heard(u64::MAX);
        assert_eq!(deck.position, AHEAD);
    }

    #[test]
    fn a_seek_keeps_what_is_there_and_forgets_the_rest() {
        let mut deck = filled(960_000);
        let (epoch, run) = (deck.epoch, deck.run);
        assert!(deck.seek(1_000));
        assert_eq!((deck.epoch, deck.run), (epoch, run + 1));
        assert_eq!(deck.samples(1_000, 1), frames(1_000, 1));
        assert!(deck.seek(700_000));
        assert_eq!(deck.epoch, epoch + 1);
        assert_eq!(
            (deck.wanted(), deck.samples(700_000, 1)),
            (Some(700_000), Vec::new())
        );
        assert!(deck.seek(10));
        assert_eq!(deck.wanted(), Some(10));
    }

    #[test]
    fn pause_end_and_again_from_the_start() {
        let mut deck = filled(1_000);
        assert!(deck.pause());
        assert!(!deck.pause());
        assert!(!deck.finish());
        assert!(deck.resume());
        deck.heard(1_000);
        assert!(deck.finish());
        assert_eq!((deck.status, deck.wanted()), (Status::Ended, None));
        assert!(deck.resume());
        assert_eq!(
            (deck.status, deck.position, deck.wanted()),
            (Status::Playing, 0, Some(0))
        );
    }

    #[test]
    fn a_piece_that_is_shorter_than_it_says_ends_where_it_ends() {
        let mut deck = Deck::default();
        deck.insert(5_000, 0, true);
        deck.take(&frames(0, 300));
        deck.take(&[]);
        assert_eq!((deck.frames, deck.wanted()), (300, None));
    }

    #[test]
    fn nothing_moves_without_a_piece() {
        let mut deck = Deck::default();
        assert!(!deck.pause() && !deck.resume() && !deck.seek(5));
        assert_eq!(deck.wanted(), None);
        deck.fail(Trouble::Damaged);
        assert!(!deck.resume() && !deck.seek(5));
        deck.fail(Trouble::NoDevice);
        assert!(deck.resume());
    }
}
