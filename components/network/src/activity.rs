//! What goes over the network: traffic per component and granted host, the
//! connections that are open, and requests that were turned away. Every list
//! belongs to one component and has a bound of its own, so none can push out
//! the entries of another.

use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;

use synordel_contracts::network::{OpenConnection, Reached, Refusal, Refused, Target, Usage};
use synordel_rt::sync::Notify;

/// Targets that were turned away and are remembered for each component.
pub const REFUSED: usize = 16;
/// Longest host name that is kept of a request.
const NAME: usize = 64;
/// Refusals of one component that are written to the system log. The log is
/// shared, so a component must not be able to fill it.
const LOGGED: u64 = 8;

/// One open connection.
pub struct Line {
    pub id: u64,
    pub component: String,
    pub target: Target,
    since: i64,
    sent: Cell<u64>,
    received: Cell<u64>,
    /// The user has ended it.
    pub ended: Cell<bool>,
    /// Wakes whoever serves it, to stop.
    pub stop: Notify,
}

#[derive(Default)]
struct Record {
    reached: Vec<Reached>,
    refused: Vec<Refused>,
    refused_total: u64,
    sent: u64,
    received: u64,
    last: i64,
}

#[derive(Default)]
pub struct Activity {
    records: BTreeMap<String, Record>,
    lines: BTreeMap<u64, Rc<Line>>,
    last_line: u64,
}

/// The name as it may be shown: bounded and without control characters. It is
/// the text of the caller and not trusted.
fn shown(host: &str) -> String {
    host.chars()
        .take(NAME)
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

pub fn target(host: &str, port: u16, protocol: synordel_contracts::network::Protocol) -> Target {
    Target {
        host: shown(host),
        port,
        protocol,
    }
}

impl Activity {
    pub fn open(&mut self, component: &str, target: Target, now: i64) -> Rc<Line> {
        self.last_line += 1;
        let line = Rc::new(Line {
            id: self.last_line,
            component: component.into(),
            target,
            since: now,
            sent: Cell::new(0),
            received: Cell::new(0),
            ended: Cell::new(false),
            stop: Notify::new(),
        });
        self.lines.insert(line.id, line.clone());
        line
    }

    /// Notes contact with the host of `line`: a connection that stands or
    /// bytes that have moved.
    pub fn moved(&mut self, line: &Line, sent: u64, received: u64, now: i64) {
        line.sent.set(line.sent.get().saturating_add(sent));
        line.received
            .set(line.received.get().saturating_add(received));
        let record = self.records.entry(line.component.clone()).or_default();
        record.sent = record.sent.saturating_add(sent);
        record.received = record.received.saturating_add(received);
        record.last = now;
        // Only granted targets come here, so the manifest bounds this list.
        let index = record.reached.iter().position(|r| r.target == line.target);
        let index = index.unwrap_or_else(|| {
            record.reached.push(Reached {
                target: line.target.clone(),
                sent: 0,
                received: 0,
                last: now,
            });
            record.reached.len() - 1
        });
        let reached = &mut record.reached[index];
        reached.sent = reached.sent.saturating_add(sent);
        reached.received = reached.received.saturating_add(received);
        reached.last = now;
    }

    pub fn close(&mut self, id: u64) {
        self.lines.remove(&id);
    }

    /// Notes a request that was turned away. True while the log may still hear
    /// of it.
    pub fn refused(
        &mut self,
        component: &str,
        target: Target,
        reason: Refusal,
        now: i64,
    ) -> bool {
        let record = self.records.entry(component.into()).or_default();
        record.refused_total = record.refused_total.saturating_add(1);
        let known = record
            .refused
            .iter_mut()
            .find(|r| r.target == target && r.reason == reason);
        match known {
            Some(refused) => {
                refused.count = refused.count.saturating_add(1);
                refused.last = now;
            }
            None => {
                if record.refused.len() >= REFUSED {
                    let oldest = record
                        .refused
                        .iter()
                        .enumerate()
                        .min_by_key(|(_, r)| r.last)
                        .map(|(index, _)| index);
                    if let Some(oldest) = oldest {
                        record.refused.remove(oldest);
                    }
                }
                record.refused.push(Refused {
                    target,
                    reason,
                    count: 1,
                    last: now,
                });
            }
        }
        record.refused_total <= LOGGED
    }

    /// The open connection `id`.
    pub fn line(&self, id: u64) -> Option<Rc<Line>> {
        self.lines.get(&id).cloned()
    }

    pub fn lines_of<'a>(&'a self, component: &'a str) -> impl Iterator<Item = &'a Rc<Line>> {
        self.lines.values().filter(move |l| l.component == component)
    }

    pub fn connections(&self) -> Vec<OpenConnection> {
        let open = |line: &Rc<Line>| OpenConnection {
            id: line.id,
            component: line.component.clone(),
            target: line.target.clone(),
            sent: line.sent.get(),
            received: line.received.get(),
            since: line.since,
        };
        self.lines.values().map(open).collect()
    }

    /// What `component` has done; `granted` and `blocked` as they are now.
    pub fn usage(&self, component: &str, granted: Vec<Target>, blocked: bool) -> Usage {
        let empty = Record::default();
        let record = self.records.get(component).unwrap_or(&empty);
        Usage {
            component: component.into(),
            blocked,
            granted,
            reached: record.reached.clone(),
            refused: record.refused.clone(),
            refused_total: record.refused_total,
            sent: record.sent,
            received: record.received,
            last: record.last,
        }
    }
}

#[cfg(test)]
mod tests {
    use alloc::format;

    use super::*;
    use synordel_contracts::network::Protocol;

    fn tcp(host: &str) -> Target {
        target(host, 80, Protocol::Tcp)
    }

    #[test]
    fn traffic_adds_up_per_host_and_component() {
        let mut activity = Activity::default();
        let a = activity.open("a", tcp("one.test"), 1);
        let b = activity.open("a", tcp("two.test"), 2);
        activity.moved(&a, 10, 0, 3);
        activity.moved(&a, 0, 4, 5);
        activity.moved(&b, 1, 1, 6);
        let usage = activity.usage("a", Vec::new(), false);
        assert_eq!((usage.sent, usage.received, usage.last), (11, 5, 6));
        assert_eq!(usage.reached.len(), 2);
        assert_eq!((usage.reached[0].sent, usage.reached[0].received), (10, 4));
        let open = activity.connections();
        assert_eq!((open[0].sent, open[0].received), (10, 4));
        activity.close(a.id);
        assert_eq!(activity.connections().len(), 1);
        // What has happened stays.
        assert_eq!(activity.usage("a", Vec::new(), false).sent, 11);
    }

    #[test]
    fn thousands_of_refused_hosts_push_out_nothing_of_others() {
        let mut activity = Activity::default();
        let line = activity.open("quiet", tcp("one.test"), 1);
        activity.moved(&line, 7, 7, 1);
        activity.refused("quiet", tcp("wrong.test"), Refusal::NotGranted, 1);
        let mut logged = 0;
        for index in 0..5000 {
            let host = format!("h{index}.test");
            let may = activity.refused("greedy", tcp(&host), Refusal::NotGranted, 2 + index);
            logged += u32::from(may);
        }
        assert_eq!(logged, LOGGED as u32);
        let greedy = activity.usage("greedy", Vec::new(), false);
        assert_eq!(greedy.refused.len(), REFUSED);
        assert_eq!(greedy.refused_total, 5000);
        // The newest ones are kept.
        assert!(greedy.refused.iter().any(|r| r.target.host == "h4999.test"));
        assert!(!greedy.refused.iter().any(|r| r.target.host == "h0.test"));
        let quiet = activity.usage("quiet", Vec::new(), false);
        assert_eq!(quiet.refused.len(), 1);
        assert_eq!((quiet.reached.len(), quiet.sent), (1, 7));
    }

    #[test]
    fn the_same_target_counts_and_its_name_is_bounded() {
        let mut activity = Activity::default();
        let long = "x".repeat(10_000);
        for now in 0..3 {
            activity.refused("a", tcp(&long), Refusal::NotGranted, now);
        }
        activity.refused("a", tcp("line\nbreak"), Refusal::Blocked, 9);
        let usage = activity.usage("a", Vec::new(), true);
        assert_eq!(usage.refused[0].count, 3);
        assert_eq!(usage.refused[0].target.host.len(), NAME);
        assert_eq!(usage.refused[1].target.host, "line?break");
    }
}
