//! Lines of the system log.

use alloc::string::String;
use core::time::Duration;

/// How much a line matters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevel {
    Error,
    Warning,
    Info,
}

/// A line such as
/// `[    0.143202] init: info synordel_init::host: synordel: ready pci`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogLine {
    /// Since the start of the system; `None` for lines in another form.
    pub time: Option<Duration>,
    /// Component, or `core`.
    pub source: String,
    pub level: LogLevel,
    pub text: String,
}

fn split_time(line: &str) -> Option<(Duration, &str)> {
    let (time, rest) = line.strip_prefix('[')?.split_once(']')?;
    let (seconds, micros) = time.trim().split_once('.')?;
    let micros = micros.get(..6)?.parse().ok()?;
    let time = Duration::from_secs(seconds.parse().ok()?) + Duration::from_micros(micros);
    Some((time, rest.trim_start()))
}

impl LogLine {
    /// Reads any line; what is missing in it stays empty.
    pub fn parse(line: &str) -> LogLine {
        let Some((time, rest)) = split_time(line) else {
            return LogLine {
                time: None,
                source: String::new(),
                level: LogLevel::Info,
                text: line.into(),
            };
        };
        let (source, rest) = rest.split_once(": ").unwrap_or(("", rest));
        let levels = [
            ("error ", LogLevel::Error),
            ("warn ", LogLevel::Warning),
            ("info ", LogLevel::Info),
            ("debug ", LogLevel::Info),
        ];
        let found = levels
            .into_iter()
            .find_map(|(word, level)| Some((level, rest.strip_prefix(word)?)));
        let (level, text) = match found {
            // The module is for developers; the component says enough.
            Some((level, rest)) => match rest.split_once(": ") {
                Some((module, text)) if !module.contains(' ') => (level, text),
                _ => (level, rest),
            },
            None if rest.starts_with("fault:") || rest.contains("panic") => (LogLevel::Error, rest),
            None => (LogLevel::Info, rest),
        };
        LogLine {
            time: Some(time),
            source: source.into(),
            level,
            text: text.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_of_components_and_core() {
        let line = LogLine::parse(
            "[   20.828539] init: warn synordel_init::supervisor: display ended: code 1",
        );
        assert_eq!(line.time, Some(Duration::from_micros(20_828_539)));
        assert_eq!(line.source, "init");
        assert_eq!(line.level, LogLevel::Warning);
        assert_eq!(line.text, "display ended: code 1");
        let fault = LogLine::parse("[    0.092132] core: fault: domain \"x\" (7): page fault");
        assert_eq!(
            (fault.source.as_str(), fault.level),
            ("core", LogLevel::Error)
        );
        let plain = LogLine::parse("[    0.012301] core: memory: 2039 MiB");
        assert_eq!(plain.level, LogLevel::Info);
        assert_eq!(plain.text, "memory: 2039 MiB");
    }

    #[test]
    fn anything_else_stays_as_it_is() {
        for text in [
            "",
            "[",
            "[]",
            "[x] y",
            "[1.2] a",
            "[ä.öüß] b",
            "loader: display 1280x800",
        ] {
            let line = LogLine::parse(text);
            assert_eq!((line.time, line.text.as_str()), (None, text));
        }
        assert_eq!(LogLine::parse("[1.000000]").text, "");
    }
}
