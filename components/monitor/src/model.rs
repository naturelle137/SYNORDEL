//! Samples of the system and what follows from two of them.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::time::Duration;

use synordel_appkit::contracts::components::components::{Info, State, System};
use synordel_appkit::contracts::storage::object_store::{Medium, Stats};

/// Seconds a history covers; there is one sample for each.
pub const HISTORY: usize = 60;

/// What the kernel counts for the instances of one component.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub messages: u64,
    pub threads: u32,
}

/// The system at one moment.
#[derive(Clone, Debug, Default)]
pub struct Sample {
    /// Monotonic time.
    pub at: Duration,
    pub components: Vec<Info>,
    pub system: System,
    /// By component id. Empty without the right to ask the kernel.
    pub usage: BTreeMap<String, Usage>,
    /// All messages of all components since the start.
    pub messages: u64,
}

/// Fill of the object store.
#[derive(Clone, Copy, Debug, Default)]
pub struct Storage {
    pub stats: Stats,
    pub medium: Option<PlaceKind>,
}

/// Whether the objects survive switching off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaceKind {
    Disk,
    Memory,
}

impl From<&Medium> for PlaceKind {
    fn from(medium: &Medium) -> Self {
        use synordel_appkit::contracts::storage::object_store::Place;
        match medium.place {
            Place::Disk => PlaceKind::Disk,
            _ => PlaceKind::Memory,
        }
    }
}

/// The newest values of something, one for each second.
#[derive(Clone, Debug)]
pub struct Series {
    values: VecDeque<f32>,
    /// The same for the charts, which share it.
    shared: Rc<[f32]>,
}

impl Default for Series {
    fn default() -> Self {
        Self {
            values: VecDeque::with_capacity(HISTORY),
            shared: Rc::from([]),
        }
    }
}

impl Series {
    fn push(&mut self, value: f32) {
        if self.values.len() == HISTORY {
            self.values.pop_front();
        }
        self.values.push_back(value);
        self.shared = self.values.iter().copied().collect();
    }

    pub fn last(&self) -> f32 {
        self.values.back().copied().unwrap_or(0.0)
    }

    pub fn values(&self) -> Rc<[f32]> {
        self.shared.clone()
    }
}

/// A component with its history.
#[derive(Clone, Debug, Default)]
pub struct Component {
    pub info: Info,
    pub usage: Usage,
    /// Per cent of one processor.
    pub cpu: Series,
    /// Messages per second.
    pub messages: Series,
}

impl Component {
    /// Share of its limit, `None` without one.
    pub fn memory_share(&self) -> Option<f32> {
        (self.info.memory_limit > 0)
            .then_some(self.info.memory as f32 / self.info.memory_limit as f32)
    }
}

/// Something that happened to a component between two samples.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Incident {
    /// It ended by itself and was started again.
    Restarted(String),
    /// It was given up after several attempts.
    Failed(String),
}

#[derive(Default)]
pub struct Model {
    pub components: Vec<Rc<Component>>,
    pub system: System,
    /// Per cent of each processor.
    pub processors: Vec<Series>,
    /// Per cent of all processors together.
    pub busy: Series,
    /// Bytes in use.
    pub memory: Series,
    /// Messages per second.
    pub messages: Series,
    pub storage: Option<Storage>,
    last: Option<Sample>,
}

/// Growth of a counter for each second. A counter that starts again, because
/// its component did, counts from zero.
fn rate(now: u64, before: u64, seconds: f64) -> f64 {
    let grown = if now >= before { now - before } else { now };
    grown as f64 / seconds
}

/// Nanoseconds of work for each second as per cent of a processor.
fn percent(now: u64, before: u64, seconds: f64) -> f32 {
    (rate(now, before, seconds) / 1e7).clamp(0.0, 100_000.0) as f32
}

impl Model {
    pub fn is_empty(&self) -> bool {
        self.last.is_none()
    }

    pub fn component(&self, id: &str) -> Option<&Rc<Component>> {
        self.components.iter().find(|c| c.info.id == id)
    }

    /// Name of a component for people.
    pub fn label<'a>(&'a self, id: &'a str) -> &'a str {
        self.component(id).map_or(id, |c| c.info.label.as_str())
    }

    /// Takes the newest sample. One that follows quickly, after an event,
    /// updates the states but is no point of the history.
    pub fn push(&mut self, sample: Sample) -> Vec<Incident> {
        let mut incidents = Vec::new();
        let seconds = match &self.last {
            Some(last) => sample.at.saturating_sub(last.at).as_secs_f64(),
            None => 0.0,
        };
        let is_point = seconds >= 0.5;
        let empty = Sample::default();
        let last = self.last.as_ref().unwrap_or(&empty);
        let mut components = Vec::with_capacity(sample.components.len());
        for info in &sample.components {
            let mut component = match self.component(&info.id) {
                Some(component) => (**component).clone(),
                None => Component::default(),
            };
            let old = last.components.iter().find(|old| old.id == info.id);
            if let Some(old) = old {
                if info.state == State::Failed && old.state != State::Failed {
                    incidents.push(Incident::Failed(info.id.clone()));
                } else if info.restarts > old.restarts {
                    incidents.push(Incident::Restarted(info.id.clone()));
                }
            }
            component.usage = sample.usage.get(&info.id).copied().unwrap_or_default();
            if is_point {
                let before = old.map_or(0, |old| old.cpu_ns);
                component.cpu.push(percent(info.cpu_ns, before, seconds));
                let before = last.usage.get(&info.id).map_or(0, |usage| usage.messages);
                let messages = rate(component.usage.messages, before, seconds);
                component.messages.push(messages as f32);
            }
            component.info = info.clone();
            components.push(Rc::new(component));
        }
        let system = &sample.system;
        if is_point {
            let count = system.cpu_busy_ns.len();
            let mut total = 0.0;
            let mut processors = core::mem::take(&mut self.processors);
            processors.resize(count, Series::default());
            for (index, series) in processors.iter_mut().enumerate() {
                let before = last.system.cpu_busy_ns.get(index).copied().unwrap_or(0);
                let share = percent(system.cpu_busy_ns[index], before, seconds).min(100.0);
                series.push(share);
                total += share;
            }
            self.processors = processors;
            self.busy.push(total / count.max(1) as f32);
            let messages = rate(sample.messages, last.messages, seconds);
            self.messages.push(messages as f32);
        }
        if is_point || self.last.is_none() {
            let used = system.memory_total.saturating_sub(system.memory_free);
            self.memory.push(used as f32);
        }
        self.components = components;
        self.system = system.clone();
        // Counters are compared with the last point, states with the last
        // sample.
        self.last = Some(match self.last.take() {
            Some(last) if !is_point => Sample {
                components: merge(&last.components, sample.components),
                ..last
            },
            _ => sample,
        });
        incidents
    }
}

/// New states with the counters of processor time of the last point.
fn merge(points: &[Info], mut states: Vec<Info>) -> Vec<Info> {
    for state in &mut states {
        if let Some(point) = points.iter().find(|point| point.id == state.id) {
            state.cpu_ns = point.cpu_ns;
        }
    }
    states
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(seconds: f64, cpu_ms: u64, restarts: u32, state: State) -> Sample {
        let info = Info {
            id: "storage".into(),
            label: "Objektspeicher".into(),
            cpu_ns: cpu_ms * 1_000_000,
            memory: 8 << 20,
            memory_limit: 32 << 20,
            restarts,
            state,
            ..Info::default()
        };
        let messages = (seconds * 1000.0) as u64;
        let usage = Usage {
            messages,
            threads: 2,
        };
        Sample {
            at: Duration::from_secs_f64(seconds),
            components: Vec::from([info]),
            system: System {
                cpu_busy_ns: Vec::from([cpu_ms * 1_000_000, 0]),
                memory_total: 100,
                memory_free: 40,
                ..System::default()
            },
            usage: BTreeMap::from([("storage".into(), usage)]),
            messages,
        }
    }

    #[test]
    fn rates_follow_from_two_samples() {
        let mut model = Model::default();
        assert!(model.push(sample(10.0, 100, 0, State::Running)).is_empty());
        assert!(model.busy.values().is_empty(), "one sample has no rate");
        model.push(sample(11.0, 350, 0, State::Running));
        let component = model.component("storage").unwrap();
        assert_eq!(component.cpu.last(), 25.0);
        assert_eq!(component.messages.last(), 1000.0);
        assert_eq!(component.memory_share(), Some(0.25));
        assert_eq!(model.processors.len(), 2);
        assert_eq!(model.busy.last(), 12.5);
        assert_eq!(model.memory.last(), 60.0);
    }

    #[test]
    fn a_restarted_component_counts_from_zero() {
        let mut model = Model::default();
        model.push(sample(10.0, 5000, 0, State::Running));
        let incidents = model.push(sample(11.0, 100, 1, State::Running));
        assert_eq!(incidents, [Incident::Restarted("storage".into())]);
        assert_eq!(model.component("storage").unwrap().cpu.last(), 10.0);
        let incidents = model.push(sample(12.0, 0, 8, State::Failed));
        assert_eq!(incidents, [Incident::Failed("storage".into())]);
    }

    #[test]
    fn samples_after_events_are_no_points_of_the_history() {
        let mut model = Model::default();
        model.push(sample(10.0, 100, 0, State::Running));
        model.push(sample(11.0, 200, 0, State::Running));
        model.push(sample(11.1, 210, 0, State::Restarting));
        let component = model.component("storage").unwrap();
        assert_eq!(component.info.state, State::Restarting);
        assert_eq!(component.cpu.values().len(), 1);
        // The next point covers the whole second.
        model.push(sample(12.0, 300, 0, State::Running));
        assert_eq!(model.component("storage").unwrap().cpu.last(), 10.0);
    }

    #[test]
    fn a_history_has_an_end() {
        let mut model = Model::default();
        for second in 0..200 {
            model.push(sample(second as f64, second, 0, State::Running));
        }
        assert_eq!(model.busy.values().len(), HISTORY);
        assert_eq!(
            model.component("storage").unwrap().cpu.values().len(),
            HISTORY
        );
    }
}
