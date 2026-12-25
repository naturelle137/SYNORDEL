//! Links of a note. The note knows its own text and nothing else; what it may
//! know about an object in a link, and every choice of one, comes from
//! `synordel.desktop.Links`.

use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;
use core::time::Duration;

use synordel_appkit::Link;
use synordel_appkit::contracts::common::ObjectId;
use synordel_appkit::contracts::links::Links;
use synordel_appkit::contracts::links::links::{self as contract, LinksError, Reference, Target};
use synordel_appkit::ui::*;
use synordel_idl::CallError;
use synordel_objects_ui::links as format;
use synordel_rt::info;
use synordel_rt::time::sleep;

use crate::note::{Message, Note};
use crate::texts::Texts;

/// Characters after `@` that still narrow the choice.
const LONGEST_QUERY: usize = 48;
/// The caret is where it is shown after the next picture.
const SHOWN: Duration = Duration::from_millis(30);
/// Changes are asked about once for many.
const SETTLE: Duration = Duration::from_millis(250);
/// Ids asked about at once, and ids of one text.
const ASKED: usize = 32;
const PRESENT: usize = 3000;
/// Mentions of this note shown at most.
const SHOWN_REFERENCES: usize = 60;

/// An `@` with what was typed after it.
#[derive(Clone, Debug, PartialEq)]
pub struct Trigger {
    /// Place of the `@`.
    pub at: usize,
    pub query: String,
}

/// The `@` the caret is writing after, if there is one. One inside of a word,
/// as in an e-mail address, is none.
pub fn trigger(document: &Document) -> Option<Trigger> {
    let selection = document.selection();
    if !selection.is_empty() {
        return None;
    }
    let caret = selection.caret;
    let before = document.slice(caret.saturating_sub(4 * LONGEST_QUERY + 8)..caret);
    let line = &before[before.rfind('\n').map_or(0, |at| at + 1)..];
    let sign = line.rfind('@')?;
    let opens = |c: char| c.is_whitespace() || "([{\"'„“‚‘«»/>".contains(c);
    if !line[..sign].chars().next_back().is_none_or(opens) {
        return None;
    }
    let query = &line[sign + 1..];
    let fits = !query.is_empty()
        && !query.starts_with(char::is_whitespace)
        && !query.ends_with("  ")
        && !query.contains('[')
        && query.chars().count() <= LONGEST_QUERY;
    let at = caret - (line.len() - sign);
    (fits && !document.is_inside_atom(at)).then(|| Trigger {
        at,
        query: query.into(),
    })
}

/// A choice that is open, or about to be.
#[derive(Clone, Debug)]
enum Choosing {
    /// After an `@` typed just now.
    Typing(Trigger),
    /// Of a link that is only text so far.
    Confirming(Range<usize>),
}

/// What the service has said.
#[derive(Clone, Debug)]
pub struct Known {
    granted: BTreeMap<ObjectId, Target>,
    references: Vec<Reference>,
    more: bool,
}

#[derive(Default)]
pub struct State {
    pub(crate) link: Option<Link<Links>>,
    /// Objects this note has been granted, by id.
    pub(crate) granted: Rc<BTreeMap<ObjectId, Target>>,
    /// Changes with `granted`.
    pub(crate) revision: u64,
    /// The service has answered once.
    answered: bool,
    pub(crate) references: Vec<Reference>,
    pub(crate) more: bool,
    choosing: Option<Choosing>,
    /// Number of the choice that is open.
    number: u64,
    /// An `@` the user has turned down.
    dismissed: Option<usize>,
}

#[derive(Clone)]
pub enum LinkMessage {
    /// The service says that something is different.
    Changed,
    Refresh,
    Known(Result<Known, LinksError>),
    /// The caret has moved.
    Moved,
    /// Time to open the choice of this number.
    Ask(u64),
    Chosen(u64, Result<Option<Target>, CallError<LinksError>>),
    /// A click on the link that begins here.
    Press(usize),
    /// The link at the caret.
    OpenAtCaret,
    /// Something that mentions this note.
    Open(ObjectId, String),
    Shown(String, bool),
}

impl State {
    pub fn new(link: Link<Links>) -> State {
        State {
            link: Some(link),
            ..State::default()
        }
    }

    /// How a link looks, from its source.
    pub fn look(&self, locale: synordel_i18n::Locale) -> impl Fn(&str) -> UnitLook + 'static {
        let (granted, answered) = (self.granted.clone(), self.answered);
        let gone = alloc::format!(" ({})", Texts::new(locale).link_recovery());
        move |source| {
            let id = format::find(source).first().map(|link| link.id);
            let target = id.and_then(|id| granted.get(&id));
            let (suffix, tone, line) = match target {
                Some(target) if target.recovery => {
                    (gone.clone(), Tone::TextDisabled, Underline::Solid)
                }
                Some(_) => (String::new(), Tone::AccentText, Underline::Solid),
                None if !answered => (String::new(), Tone::TextSecondary, Underline::Solid),
                None => (String::new(), Tone::TextSecondary, Underline::Dashed),
            };
            UnitLook { suffix, tone, line }
        }
    }

    /// The link at the caret and whether it is granted.
    pub fn at_caret(&self, document: &Document) -> Option<(format::Link, bool)> {
        let caret = document.selection().caret;
        let source = document.slice(document.atom_at(caret)?);
        let link = format::find(&source).into_iter().next()?;
        let granted = self.granted.contains_key(&link.id);
        Some((link, granted))
    }
}

impl Note {
    /// Asks the service again after a moment.
    pub(crate) fn links_later(&self) -> Task<Message> {
        let refresh = Message::Link(LinkMessage::Refresh);
        Task::after(SETTLE, refresh).keyed("links")
    }

    /// Follows what the service tells.
    pub(crate) fn follow_links(&self) -> Task<Message> {
        let Some(link) = &self.links.link else {
            return Task::none();
        };
        link.follow(|client: contract::Client, sender| async move {
            let mut events = client.events();
            sender.send(Message::Link(LinkMessage::Changed));
            while events.next().await.is_some() {
                sender.send(Message::Link(LinkMessage::Changed));
            }
        })
    }

    /// Tells the service what the text mentions and learns what of it is
    /// granted, and what mentions this note.
    fn ask(&self) -> Task<Message> {
        let Some(link) = self.links.link.clone().filter(|_| self.is_open()) else {
            return Task::none();
        };
        let mut ids = format::ids(&self.buffer.text());
        ids.truncate(PRESENT);
        let known = async move {
            let client = link.client().await.ok_or(LinksError::Store)?;
            let lost = |error: CallError<LinksError>| match error {
                CallError::Service(error) => error,
                _ => LinksError::Store,
            };
            client.present(&ids).await.map_err(lost)?;
            let mut granted = BTreeMap::new();
            for part in ids.chunks(ASKED) {
                for target in client.mentions(part).await.map_err(lost)? {
                    granted.insert(target.id, target);
                }
            }
            let mut references = Vec::new();
            let mut more = true;
            while more && references.len() < SHOWN_REFERENCES {
                let skip = references.len() as u32;
                let page = client.mentioned_by(skip).await.map_err(lost)?;
                more = page.more && !page.references.is_empty();
                references.extend(page.references);
            }
            Ok(Known {
                granted,
                references,
                more,
            })
        };
        Task::perform(known, |known| Message::Link(LinkMessage::Known(known))).keyed("known")
    }

    fn known(&mut self, known: Known, cx: &Cx) -> Task<Message> {
        let links = &mut self.links;
        let differs = !links.answered || *links.granted != known.granted;
        links.answered = true;
        links.references = known.references;
        links.more = known.more;
        if differs {
            let count = known.granted.len();
            info!(
                "links: {count} of {} granted",
                format::ids(&self.buffer.text()).len()
            );
            links.granted = Rc::new(known.granted);
            links.revision += 1;
        }
        let granted = links.granted.clone();
        if !self.is_open() || self.gone {
            return Task::none();
        }
        // A link is called like its object.
        let renamed = self.buffer.edit(|document| {
            document.rewrite_atoms(|source| {
                let link = format::find(source).into_iter().next()?;
                let target = granted.get(&link.id)?;
                Some(format::write(&target.name, &link.id))
            })
        });
        match renamed {
            true => self.changed(cx),
            false => Task::none(),
        }
    }

    /// Opens, narrows or ends the choice for what was typed. `typed`: the
    /// change was typing, not pasting.
    pub(crate) fn follow_typing(&mut self, typed: bool) -> Task<Message> {
        let found = trigger(&self.buffer.read());
        if let Some(Choosing::Typing(open)) = &self.links.choosing {
            return match found {
                Some(found) if found.at == open.at => {
                    let query = found.query.clone();
                    let changed = found.query != open.query;
                    self.links.choosing = Some(Choosing::Typing(found));
                    match changed {
                        true => self.tell_service(Some(query)),
                        false => Task::none(),
                    }
                }
                _ => self.end_choice(),
            };
        }
        let Some(found) = found else {
            self.links.dismissed = None;
            return Task::none();
        };
        if !typed || self.links.dismissed == Some(found.at) || self.links.link.is_none() {
            return Task::none();
        }
        self.begin(Choosing::Typing(found))
    }

    fn begin(&mut self, choosing: Choosing) -> Task<Message> {
        self.links.choosing = Some(choosing);
        self.links.number += 1;
        let ask = Message::Link(LinkMessage::Ask(self.links.number));
        Task::after(SHOWN, ask).keyed("choose")
    }

    /// The query for the open choice, or its end.
    fn tell_service(&self, query: Option<String>) -> Task<Message> {
        let Some(link) = self.links.link.clone() else {
            return Task::none();
        };
        let tell = async move {
            if let Some(client) = link.client().await {
                // Lost with the service; the choice ends then anyway.
                let _ = match &query {
                    Some(query) => client.query(query),
                    None => client.dismiss(),
                };
            }
        };
        Task::perform(tell, |()| Message::Link(LinkMessage::Moved))
    }

    fn end_choice(&mut self) -> Task<Message> {
        if self.links.choosing.take().is_none() {
            return Task::none();
        }
        self.links.number += 1;
        Task::cancel("choose").and(self.tell_service(None))
    }

    fn choose(&mut self, number: u64) -> Task<Message> {
        let Some(link) = self.links.link.clone() else {
            return Task::none();
        };
        let (query, prefer, confirm) = match &self.links.choosing {
            Some(Choosing::Typing(trigger)) => (trigger.query.clone(), None, false),
            Some(Choosing::Confirming(range)) => {
                let source = self.buffer.read().slice(range.clone());
                match format::find(&source).into_iter().next() {
                    Some(link) => (link.name, Some(link.id), true),
                    None => return self.end_choice(),
                }
            }
            None => return Task::none(),
        };
        let anchor = self.buffer.read().caret_on_screen();
        let anchor = synordel_appkit::contracts::common::Rect {
            x: anchor.x,
            y: anchor.y,
            width: anchor.w.max(0) as u32,
            height: anchor.h.max(0) as u32,
        };
        let chosen = async move {
            let client = link.client().await.ok_or(CallError::Disconnected)?;
            let mut answer = client.choose(anchor, &query, prefer, confirm).await;
            // The choice before is just ending.
            for _ in 0..20 {
                if !matches!(answer, Err(CallError::Service(LinksError::Busy))) {
                    break;
                }
                sleep(Duration::from_millis(20)).await;
                answer = client.choose(anchor, &query, prefer, confirm).await;
            }
            answer
        };
        Task::perform(chosen, move |answer| {
            Message::Link(LinkMessage::Chosen(number, answer))
        })
    }

    /// The user has chosen `target`: the link goes where the choice was asked
    /// for.
    fn insert(&mut self, choosing: Choosing, target: Target, cx: &Cx) -> Task<Message> {
        let link = format::write(&target.name, &target.id);
        let range = {
            let document = self.buffer.read();
            match choosing {
                Choosing::Typing(trigger) => {
                    let caret = document.selection().caret;
                    let typed = trigger.at + 1 + trigger.query.len();
                    let end = if caret > trigger.at { caret } else { typed };
                    let here = document.slice(trigger.at..trigger.at + 1) == "@";
                    here.then_some(trigger.at..end)
                }
                Choosing::Confirming(range) => {
                    let same = format::find(&document.slice(range.clone())).len() == 1;
                    (same && document.is_atom(&range)).then_some(range)
                }
            }
        };
        let Some(range) = range else {
            return Task::none();
        };
        let mut granted = (*self.links.granted).clone();
        granted.insert(target.id, target);
        self.links.granted = Rc::new(granted);
        self.links.revision += 1;
        self.buffer.edit(|document| document.replace(range, &link));
        self.changed(cx).and(Task::focus("text"))
    }

    fn open_link(&mut self, at: usize, cx: &Cx) -> Task<Message> {
        let found = {
            let document = self.buffer.read();
            document.atom_at(at).map(|range| {
                let link = format::find(&document.slice(range.clone()))
                    .into_iter()
                    .next();
                (range, link)
            })
        };
        let Some((range, Some(link))) = found else {
            return Task::none();
        };
        match self.links.granted.get(&link.id) {
            Some(target) if target.recovery => {
                let t = Texts::new(cx.locale);
                Task::toast(Toast::new(t.link_in_recovery(&target.name)).icon("info"))
            }
            Some(target) => self.show(link.id, target.name.clone()),
            None if self.look.is_none() => {
                let end = self.end_choice();
                end.and(self.begin(Choosing::Confirming(range)))
            }
            None => Task::none(),
        }
    }

    fn show(&self, id: ObjectId, name: String) -> Task<Message> {
        let Some(link) = self.links.link.clone() else {
            return Task::none();
        };
        let shown = async move {
            let client = link.client().await;
            match client {
                Some(client) => client.open(id).await == Ok(true),
                None => false,
            }
        };
        Task::perform(shown, move |shown| {
            Message::Link(LinkMessage::Shown(name, shown))
        })
    }

    pub(crate) fn link_message(&mut self, message: LinkMessage, cx: &Cx) -> Task<Message> {
        match message {
            LinkMessage::Changed => return self.links_later(),
            LinkMessage::Refresh => return self.ask(),
            LinkMessage::Known(Ok(known)) => return self.known(known, cx),
            // The next change asks again.
            LinkMessage::Known(Err(_)) => {}
            LinkMessage::Moved => {
                if matches!(&self.links.choosing, Some(Choosing::Typing(_))) {
                    return self.follow_typing(false);
                }
            }
            LinkMessage::Ask(number) if number == self.links.number => return self.choose(number),
            LinkMessage::Ask(_) => {}
            LinkMessage::Chosen(number, answer) => {
                if number != self.links.number {
                    return Task::none();
                }
                let Some(choosing) = self.links.choosing.take() else {
                    return Task::none();
                };
                match answer {
                    Ok(Some(target)) => return self.insert(choosing, target, cx),
                    Ok(None) => {
                        if let Choosing::Typing(trigger) = choosing {
                            self.links.dismissed = Some(trigger.at);
                        }
                    }
                    Err(error) => info!("no choice: {error:?}"),
                }
            }
            LinkMessage::Press(at) => return self.open_link(at, cx),
            LinkMessage::OpenAtCaret => {
                let caret = self.buffer.read().selection().caret;
                return self.open_link(caret, cx);
            }
            LinkMessage::Open(id, name) => return self.show(id, name),
            LinkMessage::Shown(_, true) => {}
            LinkMessage::Shown(name, false) => {
                let t = Texts::new(cx.locale);
                return Task::toast(Toast::problem(t.link_not_shown(&name)));
            }
        }
        Task::none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at_end(text: &str) -> Option<(usize, String)> {
        let mut document = Document::new(text);
        document.set_atoms(Rc::new(format::atoms));
        document.select(TextSelection::at(document.len()));
        trigger(&document).map(|found| (found.at, found.query))
    }

    #[test]
    fn an_at_sign_of_an_address_disturbs_nobody() {
        assert_eq!(at_end("@ein"), Some((0, "ein".into())));
        assert_eq!(at_end("Siehe @Plan Juni"), Some((6, "Plan Juni".into())));
        assert_eq!(at_end("ü\n(„@x"), Some((7, "x".into())));
        for text in [
            "name@example.org",
            "an name@e",
            "@",
            "@ später",
            "@x  ",
            "@x\ny",
            "nichts",
        ] {
            assert_eq!(at_end(text), None, "{text}");
        }
        let long = alloc::format!("@{}", "x".repeat(60));
        assert_eq!(at_end(&long), None);
        // What a link says is no beginning.
        let link = format::write("@home", &ObjectId { bytes: [3; 16] });
        assert_eq!(at_end(&link), None);
    }
}
