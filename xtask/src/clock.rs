//! Time as a machine has it. On a busy host the threads of QEMU wait for a
//! processor, often much longer than they run. This time does not count: a
//! pause or a time limit means what the machine could do in it.

use std::collections::BTreeMap;
use std::fs;
use std::time::{Duration, Instant};

pub struct Clock {
    process: u32,
    started: Instant,
    /// Nanoseconds each thread has waited for a processor, by its number.
    waited: BTreeMap<String, u64>,
    lost: Duration,
    now: Duration,
}

impl Clock {
    /// `process` is the number of the running QEMU.
    pub fn new(process: u32) -> Clock {
        Clock {
            process,
            started: Instant::now(),
            waited: BTreeMap::new(),
            lost: Duration::ZERO,
            now: Duration::ZERO,
        }
    }

    /// Time since the start without the waits of the host. Never goes back.
    pub fn now(&mut self) -> Duration {
        let mut longest = 0;
        // After the end of the process there is nothing to read, and all time
        // counts.
        let threads = fs::read_dir(format!("/proc/{}/task", self.process));
        for thread in threads.into_iter().flatten().flatten() {
            let Some(waited) = fs::read_to_string(thread.path().join("schedstat"))
                .ok()
                .and_then(|text| parse(&text))
            else {
                continue;
            };
            let name = thread.file_name().to_string_lossy().into_owned();
            let before = self.waited.insert(name, waited).unwrap_or(0);
            longest = longest.max(waited.saturating_sub(before));
        }
        // They wait side by side.
        self.lost += Duration::from_nanos(longest);
        self.now = self
            .now
            .max(self.started.elapsed().saturating_sub(self.lost));
        self.now
    }
}

/// Second field of `schedstat`: nanoseconds in the queue of a processor.
fn parse(text: &str) -> Option<u64> {
    text.split_whitespace().nth(1)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_goes_on_without_the_waits() {
        assert_eq!(parse("484688 2279658 2\n"), Some(2_279_658));
        assert_eq!(parse(""), None);
        // A process that is not there loses nothing.
        let mut clock = Clock::new(u32::MAX);
        let before = clock.now();
        std::thread::sleep(Duration::from_millis(5));
        assert!(clock.now() >= before + Duration::from_millis(5));
        // Waits are taken off, the time never goes back.
        let mut clock = Clock::new(std::process::id());
        let mut last = Duration::ZERO;
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(1));
            let now = clock.now();
            assert!(now >= last && now <= clock.started.elapsed());
            last = now;
        }
        clock.lost = Duration::from_secs(1000);
        assert_eq!(clock.now(), last);
    }
}
