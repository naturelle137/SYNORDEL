//! Windows: which context they belong to, opening and closing them, and
//! bringing them back after a restart of the system or the compositor.

use alloc::collections::BTreeSet;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::time::Duration;

use synordel_appkit::contracts::common::{ObjectId, Property, Value};
use synordel_appkit::contracts::components::components::{ComponentError, Info};
use synordel_appkit::contracts::compositor::shell_control::{
    Client as Compositor, Event, Window, WindowPlace,
};
use synordel_appkit::contracts::storage::ObjectInfo;
use synordel_appkit::{Explain, values};
use synordel_idl::CallError;
use synordel_rt::exec::select;
use synordel_rt::time::{sleep, timeout};
use synordel_rt::{info, warn};

use crate::contexts::VIEWS;
use crate::layout::{View, write_views};
use crate::shell::Shell;
use crate::sound::VOLUME_STEP;
use crate::state::{Answer, Opening, Report, Weight, number};

/// Views are written when nothing has changed for this long. It is longer than
/// the end of the system takes, so views that vanish then are not forgotten.
const SAVE_DELAY: Duration = Duration::from_millis(1500);
/// After a restart of the compositor all windows are back by then.
const RETURN: Duration = Duration::from_secs(5);
/// How long the next view waits for the window of the one before.
const APPEAR: Duration = Duration::from_secs(3);
/// The end of the system may have failed.
const END: Duration = Duration::from_secs(1);

const OBJECT_SPACE: &str = "object-space";

pub fn ends_system(action: &str) -> bool {
    matches!(action, "system.shutdown" | "system.restart")
}

/// The application for a kind of object: one for exactly this kind before one
/// for the group.
pub fn application_for<'a>(components: &'a [Info], kind: &str) -> Option<&'a Info> {
    let rank = |info: &Info| {
        let fitting = info.opens.iter().filter(|p| values::kind_matches(p, kind));
        fitting.map(|p| p.trim_end_matches('*').len()).max()
    };
    components
        .iter()
        .filter(|info| info.application)
        .filter_map(|info| Some((rank(info)?, info)))
        // The first of equal ones
        .rev()
        .max_by_key(|(rank, _)| *rank)
        .map(|(_, info)| info)
}

fn place_of(window: &Window) -> WindowPlace {
    WindowPlace {
        context: window.context,
        frame: window.frame,
        minimized: window.minimized,
        maximized: window.maximized,
    }
}

impl Shell {
    // ---- the compositor -----------------------------------------------------

    /// Follows the compositor and does what the keys of the desktop mean.
    pub(crate) async fn follow_windows(self: Rc<Self>) {
        let desktop = self.links.desktop.clone();
        desktop
            .serve(|compositor| {
                let shell = self.clone();
                async move {
                    let mut events = compositor.events();
                    shell.told.set(None);
                    shell.push_preferences(&compositor).await;
                    shell.return_windows(&compositor).await;
                    shell.sync_context().await;
                    shell.read_windows(&compositor).await;
                    // Until the compositor is gone, whatever it answers: the
                    // keys of the desktop come this way, too.
                    while let Some(event) = events.next().await {
                        match event {
                            Event::WindowsChanged => shell.read_windows(&compositor).await,
                            Event::Shortcut { name } => shell.shortcut(&name),
                            Event::Unresponsive { id } => shell.report_silence(id),
                        }
                    }
                }
            })
            .await;
    }

    /// After a restart of the compositor: everything where it was.
    async fn return_windows(self: &Rc<Self>, compositor: &Compositor) {
        let windows = self.state.borrow().windows.clone();
        if windows.is_empty() {
            return;
        }
        info!("{} windows return to their places", windows.len());
        self.settling.set(true);
        for window in windows.iter().rev() {
            let place = place_of(window);
            let sent = compositor.place_window(&window.component, window.instance, place);
            if sent.await.is_err() {
                return;
            }
        }
        let count = windows.len();
        self.spawn(|shell| async move {
            let mut seen = 0;
            let complete = async {
                // The old list counts until the first new one.
                while Rc::ptr_eq(&shell.state.borrow().windows, &windows)
                    || shell.state.borrow().windows.len() < count
                {
                    shell.watch.next(&mut seen).await;
                }
            };
            let _ = timeout(RETURN, complete).await;
            shell.settling.set(false);
            shell.save.notify_one();
        });
    }

    /// The windows of a compositor that shows the same context as the shell. A
    /// list from before or while the user goes to another one would lead back.
    async fn list_windows(&self, compositor: &Compositor) -> Result<Vec<Window>, CallError> {
        loop {
            if !self.is_told() && !self.sync_context().await {
                return Err(CallError::Disconnected);
            }
            let windows = compositor.windows().await?;
            if self.is_told() {
                return Ok(windows);
            }
        }
    }

    /// Without an answer the old list stays until the next change.
    async fn read_windows(self: &Rc<Self>, compositor: &Compositor) {
        let mut windows = match self.list_windows(compositor).await {
            Ok(windows) => windows,
            Err(error) if error.is_disconnected() => return,
            Err(error) => return warn!("cannot read the windows: {error}"),
        };
        let known: Vec<(u32, ObjectId)> = {
            let contexts = &self.state.borrow().contexts;
            contexts.iter().map(|c| (c.number(), c.id)).collect()
        };
        let of = |context: u32| known.iter().find(|(number, _)| *number == context);
        let focused = windows.iter().find(|window| window.focused);
        // A window of another context was brought to the front.
        let next = focused.and_then(|window| of(window.context)).map(|c| c.1);
        if let Some(next) = next.filter(|next| Some(*next) != self.state.borrow().current) {
            self.told.set(Some(next));
            self.enter(next);
        }
        let current = self.state.borrow().current;
        // From the time before the shell, or of a context that is gone.
        if let Some(current) = current {
            for window in windows.iter_mut().filter(|w| of(w.context).is_none()) {
                window.context = number(&current);
                let moved = compositor.move_to_context(window.id, window.context).await;
                if moved.is_err() {
                    continue;
                }
            }
        }
        self.counted.set(true);
        self.change(|state| state.windows = Rc::new(windows));
        self.save.notify_one();
    }

    /// Whether the compositor shows the current context.
    fn is_told(&self) -> bool {
        self.told.get() == self.state.borrow().current
    }

    /// The compositor shows the windows of the current context. False: it does
    /// not answer; then it is told as soon as there is one again.
    pub(crate) async fn sync_context(&self) -> bool {
        let Some(current) = self.state.borrow().current else {
            self.told.set(None);
            return true;
        };
        let context = number(&current);
        let set = |compositor: Compositor| async move { compositor.set_context(context).await };
        let is_done = self.links.desktop.call(set).await.is_ok();
        if is_done {
            self.told.set(Some(current));
        }
        is_done
    }

    fn shortcut(self: &Rc<Self>, name: &str) {
        match name {
            "intent" => self.open(Opening::Goal),
            "overview" => self.open(Opening::Overview),
            "overview-end" => self.open(Opening::Choose),
            "next-window" => self.open(Opening::Step(true)),
            "previous-window" => self.open(Opening::Step(false)),
            "context-next" => self.step(true),
            "context-previous" => self.step(false),
            "volume-up" => self.turn_volume(VOLUME_STEP),
            "volume-down" => self.turn_volume(-VOLUME_STEP),
            "volume-mute" => self.toggle_mute(),
            _ => {
                let digit = name.strip_prefix("context-");
                let digit = digit.and_then(|digit| digit.parse::<usize>().ok());
                if let Some(index) = digit.and_then(|digit| digit.checked_sub(1)) {
                    self.switch_to(index);
                }
            }
        }
    }

    /// Asks the compositor for something about one window.
    fn command<F, R>(self: &Rc<Self>, request: F)
    where
        F: Fn(Compositor) -> R + 'static,
        R: Future<
                Output = Result<
                    (),
                    CallError<synordel_appkit::contracts::compositor::shell_control::ShellError>,
                >,
            > + 'static,
    {
        self.spawn(|shell| async move {
            // The window may be gone; the next list of windows says so.
            let _ = shell.links.desktop.call(request).await;
        });
    }

    /// Shows a window, in whatever context it is.
    pub fn focus_window(self: &Rc<Self>, id: u64) {
        let context = {
            let state = self.state.borrow();
            let window = state.windows.iter().find(|window| window.id == id);
            let number = window.map(|window| window.context);
            let context = state.contexts.iter().find(|c| Some(c.number()) == number);
            context.map(|context| context.id)
        };
        if let Some(context) = context.filter(|id| Some(*id) != self.state.borrow().current) {
            self.enter(context);
        }
        self.command(move |compositor| async move { compositor.focus(id).await });
    }

    pub fn minimize_window(self: &Rc<Self>, id: u64) {
        self.command(move |compositor| async move { compositor.minimize(id, true).await });
    }

    pub fn maximize_window(self: &Rc<Self>, id: u64) {
        self.command(move |compositor| async move { compositor.maximize(id, true).await });
    }

    pub fn close_window(self: &Rc<Self>, id: u64) {
        self.command(move |compositor| async move { compositor.close(id).await });
    }

    pub fn move_window(self: &Rc<Self>, id: u64, context: ObjectId) {
        let to = number(&context);
        self.command(move |compositor| async move { compositor.move_to_context(id, to).await });
    }

    fn report_silence(self: &Rc<Self>, id: u64) {
        let title = {
            let state = self.state.borrow();
            let window = state.windows.iter().find(|window| window.id == id);
            window.map(|window| window.title.clone())
        };
        let Some(title) = title else { return };
        self.add_report(Report {
            id: 0,
            weight: Weight::Problem,
            text: self.texts().window_silent(title),
            answer: Some(Answer::EndWindow(id)),
            lasts: false,
            about: Some(alloc::format!("window {id}")),
        });
    }

    /// Ends the component of a window that does not answer; if other windows
    /// belong to other instances of it, only the window.
    pub(crate) fn end_window(self: &Rc<Self>, id: u64) {
        let component = {
            let state = self.state.borrow();
            let window = state.windows.iter().find(|window| window.id == id);
            window.and_then(|window| {
                let info = state.component(&window.component)?;
                (info.instances == 1).then(|| info.id.clone())
            })
        };
        self.command(move |compositor| async move { compositor.discard(id).await });
        if let Some(component) = component {
            self.spawn(|shell| async move {
                let end = |components: <synordel_appkit::contracts::components::Components as synordel_idl::Contract>::Client| {
                    let component = component.clone();
                    async move { components.terminate(&component).await }
                };
                let _ = shell.links.components.call(end).await;
            });
        }
    }

    // ---- opening ------------------------------------------------------------

    /// Opens an object, or shows the view that has it.
    pub fn open_object(self: &Rc<Self>, info: &ObjectInfo) {
        let window = {
            let state = self.state.borrow();
            let shows = |window: &&Window| window.object == Some(info.id);
            state.windows.iter().find(shows).map(|window| window.id)
        };
        if let Some(window) = window {
            return self.focus_window(window);
        }
        let application = {
            let state = self.state.borrow();
            application_for(&state.components, &info.kind).map(|info| info.id.clone())
        };
        let Some(application) = application else {
            return self.problem(self.texts().open_nothing(&info.name));
        };
        let object = info.id;
        self.spawn(|shell| async move { shell.launch(&application, Some(object)).await });
    }

    /// Shows an application in the current context: the view it has there, or a
    /// new one. One that runs only once is shown where it is.
    pub fn start(self: &Rc<Self>, id: &str) {
        match self.window_of(id, true) {
            Some(window) => self.focus_window(window),
            None => {
                let id = String::from(id);
                self.spawn(|shell| async move { shell.launch(&id, None).await });
            }
        }
    }

    /// The topmost window of an application, in the current context only
    /// (`here`) or first.
    pub(crate) fn window_of(&self, component: &str, here: bool) -> Option<u64> {
        let state = self.state.borrow();
        let current = state.current.as_ref().map(number);
        let mut own = state.windows.iter().filter(|w| w.component == component);
        let near = own.clone().find(|window| Some(window.context) == current);
        let found = if here {
            near
        } else {
            near.or_else(|| own.next())
        };
        found.map(|window| window.id)
    }

    pub(crate) async fn launch(self: &Rc<Self>, id: &str, object: Option<ObjectId>) {
        let label = {
            let state = self.state.borrow();
            let info = state.component(id);
            info.map_or_else(|| id.into(), |info| info.label.clone())
        };
        match self.launch_component(id, object).await {
            Ok(_) => {}
            Err(CallError::Service(ComponentError::AlreadyRunning)) => {
                match self.window_of(id, false) {
                    Some(window) => self.focus_window(window),
                    None => self.problem(self.texts().open_running(label)),
                }
            }
            Err(CallError::Service(_)) => self.problem(self.texts().open_failed(label)),
            Err(error) => self.problem(error.explain(self.locale())),
        }
    }

    async fn launch_component(
        &self,
        id: &str,
        object: Option<ObjectId>,
    ) -> Result<u64, CallError<ComponentError>> {
        let components = self.links.components.client().await;
        let components = components.ok_or(CallError::Disconnected)?;
        components.launch(id, object, &[]).await
    }

    /// Shows the configuration with the page about the network.
    pub(crate) fn open_network_settings(self: &Rc<Self>) {
        const CONFIGURATION: &str = "configuration";
        if let Some(window) = self.window_of(CONFIGURATION, false) {
            return self.focus_window(window);
        }
        self.spawn(|shell| async move {
            let page = [Property {
                name: "page".into(),
                value: Value::Text("network".into()),
            }];
            let components = shell.links.components.client().await;
            let launched = match components {
                Some(components) => components.launch(CONFIGURATION, None, &page).await.is_ok(),
                None => false,
            };
            if !launched {
                let t = shell.texts();
                shell.problem(t.open_failed(t.bar_network()));
            }
        });
    }

    // ---- saving -------------------------------------------------------------

    /// Views of the windows, for each context.
    pub(crate) fn save_views(&self) {
        if self.settling.get() || self.state.borrow().ending {
            return;
        }
        let restored = self.restored.borrow();
        let mut changed = Vec::new();
        {
            let mut state = self.state.borrow_mut();
            let state = &mut *state;
            let is_application =
                |id: &str| state.components.iter().any(|i| i.id == id && i.application);
            for context in &mut state.contexts {
                if !restored.contains(&context.id) {
                    // Still on their way.
                    continue;
                }
                let own = state
                    .windows
                    .iter()
                    .rev()
                    .filter(|window| window.context == context.number())
                    .filter(|window| is_application(&window.component));
                let views: Vec<View> = own
                    .map(|window| View {
                        component: window.component.clone(),
                        object: window.object,
                        frame: window.frame,
                        minimized: window.minimized,
                        maximized: window.maximized,
                    })
                    .collect();
                if context.views != views {
                    changed.push((context.id, write_views(&views)));
                    Rc::make_mut(context).views = views;
                }
            }
        }
        for (id, views) in changed {
            self.queue(id, VIEWS, Value::Bytes(views));
        }
    }

    pub(crate) async fn run_saver(self: Rc<Self>) {
        loop {
            self.save.notified().await;
            // Until it is quiet.
            while timeout(SAVE_DELAY, self.save.notified()).await.is_ok() {}
            self.save_views();
        }
    }

    // ---- bringing back ------------------------------------------------------

    /// Opens the views of contexts that were not opened yet: the current one
    /// first.
    pub(crate) fn restore_views(self: &Rc<Self>) {
        if !self.complete.get() {
            return;
        }
        let mut open: Vec<ObjectId> = {
            let state = self.state.borrow();
            let restored = self.restored.borrow();
            let ids = state.contexts.iter().map(|context| context.id);
            ids.filter(|id| !restored.contains(id)).collect()
        };
        let current = self.state.borrow().current;
        open.sort_by_key(|id| Some(*id) != current);
        if open.is_empty() {
            return;
        }
        // One after the other: the compositor gives the next window its place.
        self.spawn(|shell| async move {
            for id in open {
                if !shell.restoring.borrow_mut().insert(id) {
                    continue;
                }
                let views = shell.state.borrow().context(id).map(|c| c.views.clone());
                if let Some(views) = views {
                    shell.restore(id, &views).await;
                }
                shell.restoring.borrow_mut().remove(&id);
                shell.restored.borrow_mut().insert(id);
            }
            shell.save.notify_one();
        });
    }

    async fn restore(&self, context: ObjectId, views: &[View]) {
        for view in views {
            let is_there = {
                let state = self.state.borrow();
                // After a restart of the shell alone.
                state.windows.iter().any(|window| {
                    (window.component.as_str(), window.object) == (&view.component, view.object)
                        && window.context == number(&context)
                })
            };
            if is_there {
                continue;
            }
            if let Err(error) = self.restore_view(context, view).await {
                warn!("cannot open {} again: {error}", view.component);
            }
        }
    }

    async fn restore_view(
        &self,
        context: ObjectId,
        view: &View,
    ) -> Result<(), CallError<ComponentError>> {
        let place = WindowPlace {
            context: number(&context),
            frame: view.frame,
            minimized: view.minimized,
            maximized: view.maximized,
        };
        let expect = |compositor: Compositor| {
            let component = view.component.clone();
            async move { compositor.place_window(&component, 0, place).await }
        };
        let expected = self.links.desktop.call(expect).await;
        expected.map_err(CallError::widen)?;
        let instance = match self.launch_component(&view.component, view.object).await {
            // The view had shown an object it was not started with.
            Err(CallError::Service(ComponentError::Denied)) if view.object.is_some() => {
                self.launch_component(&view.component, None).await?
            }
            result => result?,
        };
        let mut seen = 0;
        let appeared = async {
            let is_there = |window: &Window| {
                (window.component.as_str(), window.instance) == (&view.component, instance)
            };
            while !self.state.borrow().windows.iter().any(is_there) {
                self.watch.next(&mut seen).await;
            }
        };
        if timeout(APPEAR, appeared).await.is_err() {
            warn!("{} shows no window", view.component);
        }
        Ok(())
    }

    /// The desktop is there: what was open comes back.
    pub(crate) async fn begin_session(self: &Rc<Self>) {
        // After a restart of the shell alone the windows are still there, and
        // must not be opened a second time.
        let mut seen = 0;
        let counted = async {
            while !self.counted.get() {
                self.watch.next(&mut seen).await;
            }
        };
        let _ = timeout(APPEAR, counted).await;
        self.complete.set(true);
        let nothing_open = {
            let state = self.state.borrow();
            let views = state
                .contexts
                .iter()
                .all(|context| context.views.is_empty());
            views && state.windows.is_empty()
        };
        self.restore_views();
        let (starts, greets) = {
            let state = self.state.borrow();
            (state.preferences.start_objects, state.greeting)
        };
        if nothing_open && starts && !greets {
            self.start(OBJECT_SPACE);
        }
    }

    /// Asks all windows of a context to close, and waits a moment for it.
    pub(crate) async fn close_views(self: &Rc<Self>, context: ObjectId) {
        let own = |shell: &Shell| -> BTreeSet<u64> {
            let state = shell.state.borrow();
            let own = state.windows.iter();
            own.filter(|window| window.context == number(&context))
                .map(|window| window.id)
                .collect()
        };
        for id in own(self) {
            self.close_window(id);
        }
        let mut seen = 0;
        let closed = async {
            while !own(self).is_empty() {
                self.watch.next(&mut seen).await;
            }
        };
        let _ = timeout(APPEAR, closed).await;
    }

    // ---- the end ------------------------------------------------------------

    /// Keeps what is open, because all windows are about to vanish.
    pub(crate) async fn prepare_end(&self) {
        self.save_views();
        self.change(|state| state.ending = true);
        select(self.flush(), sleep(END)).await;
    }

    pub(crate) fn cancel_end(&self) {
        self.change(|state| state.ending = false);
        self.save.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_best_application_for_a_kind() {
        let info = |id: &str, application, opens: &[&str]| Info {
            id: id.into(),
            application,
            opens: opens.iter().map(|&kind| kind.into()).collect(),
            ..Info::default()
        };
        let components = [
            info("store", false, &["*"]),
            info("viewer", true, &["text/*", "image/*"]),
            info("other", true, &["image/*"]),
            info("note", true, &["text/note"]),
        ];
        let best = |kind| application_for(&components, kind).map(|info| info.id.as_str());
        assert_eq!(best("text/note"), Some("note"));
        assert_eq!(best("text/plain"), Some("viewer"));
        assert_eq!(best("image/png"), Some("viewer"));
        assert_eq!(best("audio/wav"), None);
    }
}
