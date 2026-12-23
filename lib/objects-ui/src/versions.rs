//! The versions of an object, numbered, on their branches.

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use synordel_appkit::contracts::common::Origin;
use synordel_appkit::contracts::storage::{
    ObjectInfo, StoreError, VersionId, VersionInfo, data_object,
};
use synordel_appkit::ui::{Cx, Timeline, TimelineEntry, Tone, timeline};
use synordel_i18n::Locale;
use synordel_idl::CallError;

use crate::texts::Texts;

/// Name of the branch every object begins with.
pub const MAIN: &str = "main";

/// Name of a branch for the user.
pub fn branch_name(name: &str, locale: Locale) -> String {
    match name {
        MAIN => Texts::new(locale).version_main().into(),
        name => name.into(),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Version {
    pub info: VersionInfo,
    /// Counted from 1 in the order they were written.
    pub number: u32,
    lane: usize,
    /// Led to the current one.
    pub in_history: bool,
}

impl Version {
    pub fn key(&self) -> u64 {
        key(&self.info.id)
    }
}

pub fn key(version: &VersionId) -> u64 {
    let [first, ..] = version.hash.bytes.as_chunks::<8>().0 else {
        return 0;
    };
    u64::from_le_bytes(*first)
}

/// Number of the version at `index` of `all`, which has the newest first and
/// may lack the oldest ones.
fn number_at(object: &ObjectInfo, all: usize, index: usize) -> u32 {
    object.versions.max(all as u32) - index as u32
}

/// Number of a version, `all` as from `DataObject.versions`.
pub fn number(object: &ObjectInfo, all: &[VersionInfo], version: VersionId) -> u32 {
    let index = all.iter().position(|info| info.id == version);
    index.map_or(object.versions, |index| number_at(object, all.len(), index))
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Versions {
    /// Newest first.
    pub list: Rc<Vec<Version>>,
    pub head: VersionId,
    pub branch: String,
    pub branches: Vec<String>,
}

impl Versions {
    /// `all` as from `DataObject.versions`.
    pub fn new(object: &ObjectInfo, all: Vec<VersionInfo>, branches: Vec<String>) -> Versions {
        let mut history = BTreeSet::from([object.head]);
        let mut lanes: Vec<String> = Vec::from([MAIN.to_string()]);
        // Oldest first, so that lanes keep their place when others come.
        for version in all.iter().rev() {
            if !lanes.contains(&version.branch) {
                lanes.push(version.branch.clone());
            }
        }
        let count = all.len();
        let list = all.into_iter().enumerate().map(|(index, info)| {
            let in_history = history.contains(&info.id);
            if in_history {
                history.extend(info.parents.iter().copied());
            }
            Version {
                number: number_at(object, count, index),
                lane: lanes
                    .iter()
                    .position(|lane| *lane == info.branch)
                    .unwrap_or(0),
                in_history,
                info,
            }
        });
        Versions {
            list: Rc::new(list.collect()),
            head: object.head,
            branch: object.branch.clone(),
            branches,
        }
    }

    pub async fn load(
        client: &data_object::Client,
        object: &ObjectInfo,
    ) -> Result<Versions, CallError<StoreError>> {
        let all = client.versions().await?;
        Ok(Versions::new(object, all, client.branches().await?))
    }

    pub fn by_key(&self, wanted: u64) -> Option<&Version> {
        self.list.iter().find(|version| version.key() == wanted)
    }

    pub fn current(&self) -> Option<&Version> {
        self.list
            .iter()
            .find(|version| version.info.id == self.head)
    }

    /// The versions that led to the current one, oldest first, for a slider.
    pub fn history(&self) -> Vec<&Version> {
        self.list
            .iter()
            .rev()
            .filter(|version| version.in_history)
            .collect()
    }

    pub fn timeline<M: Clone + 'static>(&self, selected: Option<u64>, cx: &Cx) -> Timeline<M> {
        let mut named = BTreeSet::new();
        let entries = self.list.iter().map(|version| {
            let t = Texts::new(cx.locale);
            let info = &version.info;
            let is_current = info.id == self.head;
            let detail = format!(
                "{} · {}",
                t.version_number(version.number.into()),
                when(info.time, cx)
            );
            let mut entry = TimelineEntry::new(version.key(), title(version, cx.locale), detail)
                .lane(version.lane);
            for parent in &info.parents {
                entry = entry.parent(key(parent));
            }
            if is_current {
                entry = entry.current().badge(t.version_current(), Tone::AccentText);
            } else if named.insert(info.branch.as_str())
                && self.branches.len() > 1
                && info.branch != self.branch
            {
                // The newest one of a branch carries its name.
                let name = branch_name(&info.branch, cx.locale);
                entry = entry.badge(name, Tone::TextSecondary);
            }
            entry
        });
        timeline(entries.collect::<Vec<_>>()).selected(selected)
    }
}

/// Why it was written.
pub fn title(version: &Version, locale: Locale) -> String {
    let t = Texts::new(locale);
    let info = &version.info;
    let text = match info.message.trim() {
        "" if info.parents.is_empty() => t.version_created(),
        "" => t.version_changed(),
        message => message,
    };
    match info.origin {
        // Whoever is not the user says so.
        Origin::Agent => format!("{text} ({})", info.author),
        _ => text.into(),
    }
}

/// `vor 3 Minuten`; a clock that is a little behind is no future.
pub fn when(time: i64, cx: &Cx) -> String {
    if time >= cx.now {
        return Texts::new(cx.locale).version_now().into();
    }
    cx.locale.relative(time, cx.now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use synordel_appkit::contracts::common::ContentHash;

    #[test]
    fn numbers_lanes_and_history() {
        let id = |n: u8| VersionId {
            hash: ContentHash { bytes: [n; 32] },
        };
        let version = |n: u8, parents: &[u8], branch: &str| VersionInfo {
            id: id(n),
            parents: parents.iter().map(|n| id(*n)).collect(),
            branch: branch.into(),
            ..VersionInfo::default()
        };
        let all = vec![
            version(4, &[2], "Schatten"),
            version(3, &[2], MAIN),
            version(2, &[1], MAIN),
            version(1, &[], MAIN),
        ];
        let mut object = ObjectInfo {
            head: id(3),
            versions: 4,
            branch: MAIN.into(),
            ..ObjectInfo::default()
        };
        let names = vec![MAIN.into(), "Schatten".into()];
        let versions = Versions::new(&object, all.clone(), names.clone());
        let numbers = |list: Vec<&Version>| -> Vec<u32> { list.iter().map(|v| v.number).collect() };
        assert_eq!(numbers(versions.history()), [1, 2, 3]);
        assert_eq!(versions.list[0].lane, 1);
        assert_eq!(number(&object, &all, id(3)), 3);
        assert_eq!(number(&object, &all, id(4)), 4);
        assert_eq!(versions.current().unwrap().number, 3);
        object.head = id(4);
        let versions = Versions::new(&object, all.clone(), names.clone());
        assert_eq!(numbers(versions.history()), [1, 2, 4]);
        // The oldest ones did not fit into the message.
        object.versions = 40;
        let versions = Versions::new(&object, all, names);
        assert_eq!(numbers(versions.history()), [37, 38, 40]);
        assert_eq!(versions.by_key(key(&id(4))).unwrap().number, 40);
    }
}
