//! What the parts of the desktop show. They share one state; whoever changes
//! it tells all of them.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;
use core::time::Duration;

use synordel_appkit::ActionList;
use synordel_appkit::contracts::actions::ActionDescriptor;
use synordel_appkit::contracts::actions::consent::Request;
use synordel_appkit::contracts::audio::audio_control;
use synordel_appkit::contracts::common::ObjectId;
use synordel_appkit::contracts::components::components::Info;
use synordel_appkit::contracts::compositor::shell_control::Window;
use synordel_appkit::contracts::network::{network_status, time_sync};
use synordel_appkit::contracts::storage::ObjectInfo;
use synordel_appkit::contracts::storage::object_store::{Medium, Place};
use synordel_appkit::ui::Task;
use synordel_appkit::ui::gfx::Rect;
use synordel_i18n::Locale;
use synordel_rt::sync::Notify;

use crate::layout::{Tile, View};
use crate::music::Music;
use crate::previews::Preview;
use crate::view::plane;

/// A work area: objects on a plane, and the views that are open in it. An
/// object of kind `system/context`; its members are related with `contains`.
#[derive(Clone, Debug, PartialEq)]
pub struct Context {
    pub id: ObjectId,
    pub name: String,
    /// Place among the tabs.
    pub order: i64,
    /// When the user was last in it.
    pub active: i64,
    /// One for each member.
    pub tiles: Vec<Tile>,
    pub views: Vec<View>,
    pub members: Vec<Rc<ObjectInfo>>,
}

impl Context {
    pub fn member(&self, id: ObjectId) -> Option<&Rc<ObjectInfo>> {
        self.members.iter().find(|member| member.id == id)
    }

    pub fn number(&self) -> u32 {
        number(&self.id)
    }
}

/// Number of a context for the compositor. Made from the identity, so it is
/// the same after a restart of the shell.
pub fn number(id: &ObjectId) -> u32 {
    let (words, _) = id.bytes.as_chunks::<4>();
    let number = words
        .iter()
        .fold(0, |number, word| number ^ u32::from_le_bytes(*word));
    // 0 is where windows are before there is a shell.
    number.max(1)
}

/// Something that can be taken back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Undo {
    /// Token of the action service.
    Action(u64),
    /// Token of the intent service, for a whole plan.
    Plan(u64),
}

/// What a report offers besides reading it.
#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    Undo(Undo),
    /// Starts an application or shows it.
    Start(String),
    /// Opens an application again that has ended.
    Reopen(String, Option<ObjectId>),
    /// Ends the component of a window that does not answer.
    EndWindow(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weight {
    Done,
    /// Something happened by itself and is good again.
    News,
    Problem,
}

/// Short report at the bottom of the desktop.
#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    pub id: u64,
    pub weight: Weight,
    pub text: String,
    pub answer: Option<Answer>,
    /// Stays until it is answered.
    pub lasts: bool,
    /// Replaces an earlier one about the same thing.
    pub about: Option<String>,
}

/// Something that takes longer.
#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub id: u64,
    pub text: String,
}

/// A place on the screen in device pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Anchor {
    /// Below it: things of the top bar.
    Below(Rect),
    /// Beside it: things of the rail.
    Beside(Rect),
    At(i32, i32),
}

/// What opens above everything.
#[derive(Clone)]
pub enum Opening {
    Goal,
    Overview,
    ContextMenu(ObjectId, Anchor),
    /// The menu of the plane, for what is selected there.
    Plane(Anchor),
    NewContext(Anchor),
    Rename(ObjectId, String, Anchor),
    Application(String, Anchor),
    Power(Anchor),
    Calendar(Anchor),
    Activity(Anchor),
    Keymap(Anchor),
    Sound(Anchor),
    Network(Anchor),
    /// An action that has questions, on an object.
    Prompt(ActionDescriptor, Option<Rc<ObjectInfo>>),
    Consent(Request),
    /// The user's word before the system ends.
    End {
        reboot: bool,
    },
    Greeting,
    /// Next or previous choice of what is open.
    Step(bool),
    /// Takes what is chosen in the overview.
    Choose,
}

/// Preferences of the user the desktop has to know.
#[derive(Clone, Debug, PartialEq)]
pub struct Preferences {
    pub dark: bool,
    pub scale: u32,
    pub motion: bool,
    /// BCP 47 with the extension for the time zone.
    pub language: String,
    /// How the user is called, or nothing.
    pub name: String,
    pub keymap: String,
    pub repeat_delay: u32,
    pub repeat_rate: u32,
    /// Opens the object space when nothing else was open.
    pub start_objects: bool,
    /// The sounds for notices, refusals and finished tasks are wanted.
    pub system_sounds: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Preferences {
            dark: true,
            scale: 100,
            motion: true,
            language: "de-DE".into(),
            name: String::new(),
            keymap: "de".into(),
            repeat_delay: 400,
            repeat_rate: 30,
            start_objects: false,
            system_sounds: false,
        }
    }
}

#[derive(Default)]
pub struct State {
    pub locale: Locale,
    pub preferences: Preferences,
    /// In the order of the tabs. Never empty once the store has answered.
    pub contexts: Vec<Rc<Context>>,
    pub current: Option<ObjectId>,
    /// The topmost first.
    pub windows: Rc<Vec<Window>>,
    pub components: Rc<Vec<Info>>,
    pub actions: ActionList,
    pub medium: Option<Medium>,
    /// Volume and device, once the mixer has said.
    pub sound: Option<audio_control::State>,
    /// The piece that plays or is paused.
    pub music: Option<Music>,
    /// Counts the presses of a volume key; each one shows the volume.
    pub volume_shown: u64,
    /// `None` until the services have answered.
    pub network: Option<network_status::State>,
    pub time: Option<time_sync::State>,
    pub reports: Vec<Report>,
    pub jobs: Vec<Job>,
    /// Questions of others that wait for the user's word.
    pub requests: Vec<Request>,
    /// Pictures for the tiles of images.
    pub previews: BTreeMap<ObjectId, Preview>,
    /// How far the plane is moved, logical pixels.
    pub pan: (i32, i32),
    /// Objects selected on the plane.
    pub selected: Vec<ObjectId>,
    /// Logical size of the plane.
    pub plane: (i32, i32),
    /// Label beside a bar.
    pub hint: Option<Hint>,
    /// For the part that shows everything above the desktop.
    pub openings: VecDeque<Opening>,
    /// What was chosen in the menu of the plane, for the plane.
    pub commands: Vec<plane::Message>,
    /// Something is open there.
    pub open: bool,
    pub greeting: bool,
    pub ending: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hint {
    pub text: String,
    /// On the surface of the bar, device pixels.
    pub at: Rect,
    pub rail: bool,
}

impl State {
    pub fn context(&self, id: ObjectId) -> Option<&Rc<Context>> {
        self.contexts.iter().find(|context| context.id == id)
    }

    pub fn current(&self) -> Option<&Rc<Context>> {
        self.context(self.current?)
    }

    /// The window with the keyboard, also while something is open above it.
    pub fn focused(&self) -> Option<&Window> {
        self.windows.iter().find(|window| window.focused)
    }

    pub fn component(&self, id: &str) -> Option<&Info> {
        self.components.iter().find(|info| info.id == id)
    }

    /// The object the user is looking at.
    pub fn focus(&self) -> Option<ObjectId> {
        match self.focused() {
            Some(window) => window.object,
            None => match self.selected[..] {
                [one] => Some(one),
                _ => None,
            },
        }
    }

    /// The objects are lost when the machine is switched off.
    pub fn is_volatile(&self) -> bool {
        let place = self.medium.as_ref().map(|medium| medium.place);
        place.is_some_and(|place| place != Place::Disk)
    }
}

/// Tells all parts that the state has changed; several changes at once are
/// one message.
#[derive(Default)]
pub struct Watch {
    version: Cell<u64>,
    changed: Notify,
}

impl Watch {
    pub fn notify(&self) {
        self.version.set(self.version.get() + 1);
        self.changed.notify_all();
    }

    /// Waits for a change since `seen` and remembers it there.
    pub async fn next(&self, seen: &mut u64) {
        while *seen == self.version.get() {
            self.changed.notified().await;
        }
        *seen = self.version.get();
    }

    /// Task for [`synordel_appkit::ui::App::start`].
    pub fn follow<M: Clone + 'static>(self: &Rc<Self>, message: M) -> Task<M> {
        let watch = self.clone();
        Task::run(move |sender| async move {
            let mut seen = watch.version.get();
            loop {
                watch.next(&mut seen).await;
                sender.send(message.clone());
            }
        })
    }
}

/// How long reports stay.
pub const REPORT_TIME: Duration = Duration::from_secs(8);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_of_contexts() {
        let id = |n| ObjectId { bytes: [n; 16] };
        assert_ne!(number(&id(0)), 0);
        let mut bytes = [0; 16];
        bytes[5] = 3;
        assert_eq!(number(&ObjectId { bytes }), 0x300);
    }
}
