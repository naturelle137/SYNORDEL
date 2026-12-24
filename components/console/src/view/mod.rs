//! The interface: what was asked and what came of it, and below the line for
//! the next command.

mod output;
mod prompt;
mod viewport;

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::time::Duration;

use synordel_appkit::contracts::actions::ActionDescriptor;
use synordel_appkit::contracts::storage::Query;
use synordel_appkit::ui::*;
use synordel_appkit::{Connections, about};

use crate::complete::{Completion, Wanted, accept, complete};
use crate::data::{Data, Table};
use crate::language::quote;
use crate::run::{Failure, Output, Session, Surroundings};
use crate::texts::Texts;
use crate::world::World;

/// Commands shown; older ones only remain in the history.
const BLOCKS: usize = 200;
/// Commands that are kept while the console runs.
const HISTORY: usize = 1000;
/// Names of objects offered at once.
const NAMES: u32 = 8;
const INPUT: &str = "input";

#[derive(Clone, Debug)]
pub(crate) enum State {
    Running,
    Done(Rc<Output>),
    Failed(Failure),
}

/// One command with its result.
#[derive(Clone, Debug)]
pub(crate) struct Block {
    pub number: u64,
    pub line: String,
    pub state: State,
    /// The table as the user has ordered it here, with column and direction.
    pub table: Option<(Table, Option<(usize, bool)>)>,
    pub selection: Selection,
    pub undone: bool,
}

#[derive(Clone)]
pub enum Message {
    Connections,
    Actions(Rc<Vec<ActionDescriptor>>),
    History(Result<Vec<String>, String>),
    Input(String),
    Submit,
    /// Runs a line as if it had been typed.
    Run(String),
    /// Puts a line into the input to be changed.
    Edit(String),
    Finished(u64, Result<Rc<Output>, Failure>),
    Stop,
    Older,
    Newer,
    Accept(Option<usize>),
    Names(Wanted, Result<Vec<String>, String>),
    Escape,
    Scroll(i32),
    Clear,
    Undo(u64),
    Undone(u64, Result<Vec<String>, String>),
    SortTable(u64, usize, bool),
    SelectRows(u64, Selection),
    CopyRows(u64),
    CopyBlock(u64),
    Open(u64, usize),
    Save,
    Saved(Vec<String>, Result<(), String>),
    About(bool),
    Closed,
}

/// The application "Console".
pub struct Console {
    world: Rc<dyn World>,
    connections: Connections,
    session: Rc<Session>,
    actions: Rc<Vec<ActionDescriptor>>,
    blocks: Vec<Rc<Block>>,
    next: u64,
    running: Option<u64>,
    input: String,
    /// Entries of the history, the oldest first, and the one in the input.
    history: Vec<String>,
    at: Option<usize>,
    /// What was typed before going back in the history.
    draft: String,
    completion: Completion,
    /// Suggestion that Tab takes.
    picked: usize,
    /// The user went to it with the arrow keys, so Enter takes it, too.
    is_picked: bool,
    hidden: bool,
    names: (Option<Wanted>, Vec<String>),
    /// Commands not yet part of the stored history.
    unsaved: Vec<String>,
    scrolled: (u64, i32),
    about: bool,
    closing: bool,
}

impl Console {
    pub fn new(world: Rc<dyn World>, connections: Connections) -> Console {
        Console {
            session: Rc::new(Session::new(world.clone())),
            world,
            connections,
            actions: Rc::default(),
            blocks: Vec::new(),
            next: 1,
            running: None,
            input: String::new(),
            history: Vec::new(),
            at: None,
            draft: String::new(),
            completion: Completion::default(),
            picked: 0,
            is_picked: false,
            hidden: false,
            names: (None, Vec::new()),
            unsaved: Vec::new(),
            scrolled: (0, 0),
            about: false,
            closing: false,
        }
    }

    fn watch_actions(&self) -> Task<Message> {
        let world = self.world.clone();
        Task::run(move |sender| {
            let report = move |actions| sender.send(Message::Actions(actions));
            world.watch_actions(Rc::new(report))
        })
    }

    fn block(&mut self, number: u64) -> Option<&mut Block> {
        let block = self.blocks.iter_mut().find(|block| block.number == number);
        block.map(Rc::make_mut)
    }

    /// Suggestions for the input, and the question to the store they need.
    fn suggest(&mut self, cx: &Cx) -> Task<Message> {
        (self.picked, self.is_picked) = (0, false);
        let names = self.names.1.clone();
        self.completion = complete(&self.input, &self.session, &self.actions, &names, cx.locale);
        let Some(wanted) = self.completion.wanted.clone() else {
            self.names = (None, Vec::new());
            return Task::cancel("names");
        };
        if self.names.0.as_ref() == Some(&wanted) {
            return Task::none();
        }
        self.names.0 = Some(wanted.clone());
        let query = Query {
            text: wanted.text.clone(),
            kinds: wanted.kinds.clone(),
            limit: NAMES,
            ..Query::default()
        };
        let found = self.world.objects(query);
        let names = async move {
            let found = found.await?;
            Ok(found.into_iter().map(|object| object.name).collect())
        };
        Task::perform(names, move |names| Message::Names(wanted, names)).keyed("names")
    }

    fn set_input(&mut self, text: String, cx: &Cx) -> Task<Message> {
        self.input = text;
        self.hidden = false;
        self.suggest(cx).and(Task::focus(INPUT))
    }

    fn submit(&mut self, line: String, cx: &Cx) -> Task<Message> {
        let line: String = line.trim().into();
        if line.is_empty() || self.running.is_some() {
            return Task::none();
        }
        let number = self.next;
        self.next += 1;
        self.running = Some(number);
        self.blocks.push(Rc::new(Block {
            number,
            line: line.clone(),
            state: State::Running,
            table: None,
            selection: Selection::none(),
            undone: false,
        }));
        let old = self.blocks.len().saturating_sub(BLOCKS);
        self.blocks.drain(..old);
        if self.history.last() != Some(&line) {
            self.history.push(line.clone());
            self.unsaved.push(line.clone());
        }
        let old = self.history.len().saturating_sub(HISTORY);
        self.history.drain(..old);
        self.at = None;
        self.draft.clear();
        self.input.clear();
        let _ = self.suggest(cx);
        let session = self.session.clone();
        let around = Surroundings {
            locale: cx.locale,
            now: cx.now,
            actions: self.actions.clone(),
        };
        let run = async move { session.run(&line, &around).await.map(Rc::new) };
        Task::perform(run, move |result| Message::Finished(number, result))
            .keyed("run")
            .and(Task::after(Duration::from_secs(2), Message::Save).keyed("save"))
            .and(Task::focus(INPUT))
    }

    fn finished(
        &mut self,
        number: u64,
        result: Result<Rc<Output>, Failure>,
        cx: &Cx,
    ) -> Task<Message> {
        if self.running != Some(number) {
            return Task::none();
        }
        self.running = None;
        let mut task = Task::none();
        if let Ok(output) = &result {
            if output.clear {
                self.blocks.clear();
                return Task::none();
            }
            if let Some(text) = &output.copy {
                task = Task::copy(text.as_str());
            }
        }
        if let Ok(output) = &result
            && !output.undone.is_empty()
        {
            for block in &mut self.blocks {
                if matches!(&block.state, State::Done(done) if done.undo == output.undone) {
                    Rc::make_mut(block).undone = true;
                }
            }
        }
        if let Some(block) = self.block(number) {
            if let Ok(output) = &result
                && let Data::Table(table) = &output.data
            {
                block.table = Some((table.clone(), None));
            }
            block.state = match result {
                Ok(output) => State::Done(output),
                Err(failure) => State::Failed(failure),
            };
        }
        // Variables may have changed what can be suggested.
        task.and(self.suggest(cx))
    }

    fn save(&mut self) -> Task<Message> {
        if self.unsaved.is_empty() {
            return match self.closing {
                true => Task::message(Message::Closed),
                false => Task::none(),
            };
        }
        let lines = core::mem::take(&mut self.unsaved);
        let saved = self.world.remember(lines.clone());
        Task::perform(saved, move |result| Message::Saved(lines, result))
    }

    fn older(&mut self, cx: &Cx) -> Task<Message> {
        if self.is_picked && self.picked > 0 {
            self.picked -= 1;
            return Task::none();
        }
        let next = match self.at {
            None if self.history.is_empty() => return Task::none(),
            None => {
                self.draft = self.input.clone();
                self.history.len() - 1
            }
            Some(0) => return Task::none(),
            Some(at) => at - 1,
        };
        self.at = Some(next);
        let task = self.set_input(self.history[next].clone(), cx);
        self.hidden = true;
        task
    }

    fn newer(&mut self, cx: &Cx) -> Task<Message> {
        match self.at {
            None => {
                let count = self.completion.suggestions.len();
                if !self.hidden && count > 0 {
                    let next = if self.is_picked { self.picked + 1 } else { 0 };
                    (self.picked, self.is_picked) = (next.min(count - 1), true);
                }
                Task::none()
            }
            Some(at) if at + 1 < self.history.len() => {
                self.at = Some(at + 1);
                let task = self.set_input(self.history[at + 1].clone(), cx);
                self.hidden = true;
                task
            }
            Some(_) => {
                self.at = None;
                let draft = core::mem::take(&mut self.draft);
                self.set_input(draft, cx)
            }
        }
    }

    fn accept(&mut self, index: usize, cx: &Cx) -> Task<Message> {
        let Some(suggestion) = self.completion.suggestions.get(index) else {
            return Task::none();
        };
        let line = accept(&self.input, &self.completion, suggestion);
        self.at = None;
        self.set_input(line, cx)
    }

    /// Table of a block as text, all rows or the selected ones.
    fn rows_text(&self, number: u64, selected: bool, cx: &Cx) -> Option<String> {
        let block = self.blocks.iter().find(|block| block.number == number)?;
        let (table, _) = block.table.as_ref()?;
        let rows: Vec<usize> = match selected && !block.selection.is_empty() {
            true => block.selection.iter().collect(),
            false => (0..table.rows.len()).collect(),
        };
        Some(table.to_text(rows.into_iter(), cx.locale, cx.now))
    }
}

/// A command for an action on an object, ready for its further arguments.
pub(crate) fn command_for(action: &str, name: &str) -> String {
    alloc::format!("{action} {} ", quote(name))
}

impl App for Console {
    type Message = Message;

    fn start(&mut self, cx: &Cx) -> Task<Message> {
        self.world.set_locale(cx.locale);
        self.connections
            .watch(Message::Connections)
            .and(self.watch_actions().keyed("actions"))
            .and(Task::perform(self.world.history(), Message::History))
            .and(Task::focus(INPUT))
    }

    fn view(&self, cx: &Cx) -> Element<Message> {
        let t = Texts::new(cx.locale);
        let content: Element<Message> = if self.blocks.is_empty() {
            self.view_welcome(cx)
        } else {
            let blocks = self.blocks.iter().map(|block| self.view_block(block, cx));
            column(blocks).gap(16).padding(16)
        };
        let menu = move || {
            Menu::new()
                .item(t.view_clear(), Message::Clear)
                .icon("close")
                .shortcut(Shortcut::ctrl('l'))
                .item(t.view_help(), Message::Run("help".into()))
                .icon("info")
                .separator()
                .item(t.view_about(), Message::About(true))
        };
        let output = viewport::viewport(content, self.next, self.scrolled).context_menu(menu);
        let mut view = col![output.grow(1), divider()]
            .push_some(self.view_suggestions(cx))
            .push(self.view_input(cx))
            .push(self.view_hint(cx))
            .push_some(self.connections.notice(cx.locale))
            .element()
            .shortcut(Shortcut::key(Key::Up), Message::Older)
            .shortcut(Shortcut::key(Key::Down), Message::Newer)
            .shortcut(Shortcut::key(Key::PageUp), Message::Scroll(-1))
            .shortcut(Shortcut::key(Key::PageDown), Message::Scroll(1))
            .shortcut(Shortcut::key(Key::Escape), Message::Escape)
            .shortcut(Shortcut::ctrl('l'), Message::Clear);
        if self.shows_suggestions() {
            view = view.shortcut(Shortcut::key(Key::Tab), Message::Accept(None));
        }
        let about = self
            .about
            .then(|| about(t.name(), "console", None, cx.locale, Message::About(false)));
        stack![view].push_some(about).into()
    }

    fn update(&mut self, message: Message, cx: &Cx) -> Task<Message> {
        self.world.set_locale(cx.locale);
        match message {
            Message::Connections => {}
            Message::Actions(actions) => {
                self.actions = actions;
                return self.suggest(cx);
            }
            Message::History(Ok(mut history)) => {
                // Commands typed before the answer came are the newest.
                history.append(&mut self.history);
                self.history = history;
            }
            // Without a store there is none; the line about services says so.
            Message::History(Err(_)) => {}
            Message::Input(text) => {
                self.input = text;
                self.at = None;
                self.hidden = false;
                return self.suggest(cx);
            }
            Message::Submit if self.is_picked && self.shows_suggestions() => {
                return self.accept(self.picked, cx);
            }
            Message::Submit => {
                let line = self.input.clone();
                return self.submit(line, cx);
            }
            Message::Run(line) => return self.submit(line, cx),
            Message::Edit(line) => {
                self.at = None;
                return self.set_input(line, cx);
            }
            Message::Finished(number, result) => return self.finished(number, result, cx),
            Message::Stop => {
                let Some(number) = self.running.take() else {
                    return Task::none();
                };
                let text = Texts::new(cx.locale).problem_stopped().into();
                if let Some(block) = self.block(number) {
                    block.state = State::Failed(Failure { text, span: None });
                }
                return Task::cancel("run").and(Task::focus(INPUT));
            }
            Message::Older => return self.older(cx),
            Message::Newer => return self.newer(cx),
            Message::Accept(index) => return self.accept(index.unwrap_or(self.picked), cx),
            Message::Names(wanted, names) => {
                if self.names.0.as_ref() == Some(&wanted) {
                    self.names.1 = names.unwrap_or_default();
                    return self.suggest(cx);
                }
            }
            Message::Escape => {
                if self.running.is_some() {
                    return Task::message(Message::Stop);
                }
                self.hidden = true;
                return Task::focus(INPUT);
            }
            Message::Scroll(pages) => self.scrolled = (self.scrolled.0 + 1, pages),
            Message::Clear => {
                self.blocks
                    .retain(|block| matches!(block.state, State::Running));
                return Task::focus(INPUT);
            }
            Message::Undo(number) => {
                let block = self.blocks.iter().find(|block| block.number == number);
                let Some(State::Done(output)) = block.map(|block| block.state.clone()) else {
                    return Task::none();
                };
                let session = self.session.clone();
                let locale = cx.locale;
                let undo = async move { session.undo(&output.undo, locale).await };
                return Task::perform(undo, move |result| Message::Undone(number, result));
            }
            Message::Undone(number, Ok(_)) => {
                if let Some(block) = self.block(number) {
                    block.undone = true;
                }
            }
            Message::Undone(number, Err(reason)) => {
                // It will not work the next time either.
                if let Some(block) = self.block(number)
                    && let State::Done(output) = &mut block.state
                {
                    Rc::make_mut(output).undo.clear();
                }
                return Task::toast(Toast::problem(reason));
            }
            Message::SortTable(number, column, ascending) => {
                if let Some(block) = self.block(number)
                    && let Some((table, sort)) = &mut block.table
                {
                    *table = table.sorted(column, ascending);
                    *sort = Some((column, ascending));
                    block.selection = Selection::none();
                }
            }
            Message::SelectRows(number, selection) => {
                if let Some(block) = self.block(number) {
                    block.selection = selection;
                }
            }
            Message::CopyRows(number) => {
                return self
                    .rows_text(number, true, cx)
                    .map_or(Task::none(), Task::copy);
            }
            Message::CopyBlock(number) => {
                let block = self.blocks.iter().find(|block| block.number == number);
                let text = match block.map(|block| &block.state) {
                    Some(State::Done(output)) => {
                        let reports: Vec<&str> = output
                            .reports
                            .iter()
                            .map(|report| report.text.as_str())
                            .collect();
                        let data = match self.rows_text(number, false, cx) {
                            Some(rows) => rows,
                            None => output.data.to_text(cx.locale, cx.now),
                        };
                        let mut text = reports.join("\n");
                        if !text.is_empty() && !data.is_empty() {
                            text.push('\n');
                        }
                        text + &data
                    }
                    Some(State::Failed(failure)) => failure.text.clone(),
                    _ => return Task::none(),
                };
                return Task::copy(text);
            }
            Message::Open(number, row) => {
                let block = self.blocks.iter().find(|block| block.number == number);
                let object = block
                    .and_then(|block| block.table.as_ref())
                    .and_then(|(table, _)| table.rows.get(row)?.object.clone());
                if let Some(object) = object {
                    let id = synordel_appkit::values::object_id(&object.id);
                    return self.submit(alloc::format!("object.open {id}"), cx);
                }
            }
            Message::Save => return self.save(),
            Message::Saved(_, Ok(())) if self.closing => return Task::close(),
            Message::Saved(_, Ok(())) => {}
            Message::Saved(_, Err(_)) if self.closing => return Task::close(),
            Message::Saved(mut lines, Err(reason)) => {
                lines.append(&mut self.unsaved);
                self.unsaved = lines;
                let text = Texts::new(cx.locale).view_history_lost(reason);
                return Task::toast(Toast::problem(text));
            }
            Message::About(open) => self.about = open,
            Message::Closed => return Task::close(),
        }
        Task::none()
    }

    fn title(&self, cx: &Cx) -> Option<String> {
        Some(Texts::new(cx.locale).name().into())
    }

    fn close_requested(&mut self, _: &Cx) -> Task<Message> {
        self.closing = true;
        // A store that is away must not keep the window open.
        let patience = Task::after(Duration::from_millis(1500), Message::Closed);
        self.save().and(patience)
    }
}
