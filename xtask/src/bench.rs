//! `cargo xtask bench`: time from power on to certain lines, and everything
//! the guest measures itself (`bench <name> <number> <unit>`).

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::Args;
use serde::Serialize;

use crate::compile;
use crate::session::{MachineOptions, Session};

#[derive(Args)]
pub struct Options {
    #[command(flatten)]
    compile: compile::Options,
    #[command(flatten)]
    machine: MachineOptions,
    /// Number of starts.
    #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u32).range(1..=100))]
    runs: u32,
    /// Command line for kernel and init.
    #[arg(long)]
    cmdline: Option<String>,
    /// Lines whose time is measured, in the order of their appearance.
    #[arg(long = "until", value_name = "TEXT")]
    marks: Vec<String>,
    /// Wait until the machine ends, for measurements of the guest.
    #[arg(long)]
    until_exit: bool,
    /// Time limit for one start in seconds.
    #[arg(long, default_value_t = 60)]
    timeout: u64,
    /// Write the result to this file.
    #[arg(long, value_name = "FILE")]
    json: Option<PathBuf>,
}

#[derive(Serialize)]
struct Measurement {
    name: String,
    unit: String,
    median: f64,
    minimum: f64,
    maximum: f64,
    runs: usize,
}

pub fn bench(options: &Options) -> Result<()> {
    let image = options.machine.image(&options.compile)?;
    let timeout = Duration::from_secs(options.timeout) * options.machine.patience();
    let mut marks = vec![
        "loader: Synordel loader".to_owned(),
        "loader: entering core".to_owned(),
    ];
    marks.extend(options.marks.iter().cloned());

    let mut values: BTreeMap<(String, String), Vec<f64>> = BTreeMap::new();
    for _ in 0..options.runs {
        let mut settings = options.machine.session("bench", &image);
        settings.command_line = options.cmdline.clone();
        let mut session = Session::start(&settings)?;
        for mark in &marks {
            let time = session.wait_line(mark, timeout)?;
            let key = (format!("time to `{mark}`"), "ms".to_owned());
            values
                .entry(key)
                .or_default()
                .push(time.as_secs_f64() * 1e3);
        }
        if options.until_exit {
            session
                .wait_exit(timeout)?
                .context("the machine did not end in time")?;
        }
        for (key, value) in session.log()?.lines().filter_map(parse) {
            values.entry(key).or_default().push(value);
        }
    }

    let measurements: Vec<Measurement> = values
        .into_iter()
        .map(|((name, unit), mut values)| {
            values.sort_by(f64::total_cmp);
            Measurement {
                name,
                unit,
                median: values[values.len() / 2],
                minimum: values[0],
                maximum: values[values.len() - 1],
                runs: values.len(),
            }
        })
        .collect();
    for m in &measurements {
        println!(
            "{:<48} {:>12.1} {} ({:.1} to {:.1}, {} runs)",
            m.name, m.median, m.unit, m.minimum, m.maximum, m.runs
        );
    }
    if let Some(path) = &options.json {
        fs::write(path, serde_json::to_string_pretty(&measurements)?)
            .with_context(|| format!("cannot write {}", path.display()))?;
    }
    Ok(())
}

/// `… bench <name> <number> <unit>`
fn parse(line: &str) -> Option<((String, String), f64)> {
    let (prefix, rest) = line.split_once("bench ")?;
    if !(prefix.is_empty() || prefix.ends_with([' ', ':', ']'])) {
        return None;
    }
    let words: Vec<&str> = rest.split_ascii_whitespace().collect();
    let [name @ .., value, unit] = words.as_slice() else {
        return None;
    };
    let value: f64 = value.parse().ok()?;
    (!name.is_empty() && value.is_finite()).then(|| ((name.join(" "), (*unit).to_owned()), value))
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn lines() {
        let key = ("ipc round trip".to_owned(), "ns".to_owned());
        assert_eq!(
            parse("[1.0] core: bench ipc round trip 812.5 ns"),
            Some((key, 812.5))
        );
        assert_eq!(parse("workbench a 1 ns"), None);
        assert_eq!(parse("bench 1 ns"), None);
        assert_eq!(parse("bench a b c"), None);
    }
}
