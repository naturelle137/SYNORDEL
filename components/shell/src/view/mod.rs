//! The parts of the desktop. Each is an interface on a layer of its own; all
//! of them show the same state and ask the same shell to do things.

mod activity;
mod bar;
mod calendar;
mod goal;
mod hint;
mod notice;
mod overview;
pub mod plane;
mod popover;
mod rail;
mod stage;
mod volume;
pub mod widgets;

pub use bar::Bar;
pub use notice::Notices;
pub use plane::Plane;
pub use rail::Rail;
pub use stage::Stage;
pub use volume::{SIZE as VOLUME, Volume};

use alloc::rc::Rc;

use synordel_appkit::contracts::common::ObjectId;
use synordel_appkit::contracts::storage::ObjectInfo;

use crate::shell::Shell;

/// Logical sizes of the bars.
pub const BAR: i32 = 36;
pub const RAIL: i32 = 56;
/// Width of a report.
pub const NOTICE: i32 = 520;

/// Number of an object for widgets.
pub fn key(id: &ObjectId) -> u64 {
    let (words, _) = id.bytes.as_chunks::<8>();
    words
        .iter()
        .fold(0, |key, word| key ^ u64::from_le_bytes(*word))
}

impl Shell {
    pub(crate) fn context_by_key(&self, wanted: u64) -> Option<ObjectId> {
        let state = self.state.borrow();
        let ids = state.contexts.iter().map(|context| context.id);
        ids.into_iter().find(|id| key(id) == wanted)
    }

    pub(crate) fn member_by_key(&self, wanted: u64) -> Option<Rc<ObjectInfo>> {
        let state = self.state.borrow();
        let members = &state.current()?.members;
        members.iter().find(|m| key(&m.id) == wanted).cloned()
    }
}
