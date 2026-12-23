//! Reports at the bottom of the desktop: what was done, with a way back, and
//! what has happened by itself.

use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::vec::Vec;

use synordel_appkit::LayerHandle;
use synordel_appkit::ui::*;

use super::NOTICE;
use crate::shell::Shell;
use crate::state::{Answer, REPORT_TIME, Report, Weight};
use crate::texts::Texts;

const GAP: i32 = 8;
const ROW: i32 = 44;
/// Height of a further line, and how many there are at most.
const LINE: i32 = 17;
const LINES: usize = 4;

pub struct Notices {
    shell: Rc<Shell>,
    layer: LayerHandle,
    /// Until when each one stays, on the clock of the interface.
    until: BTreeMap<u64, i64>,
    /// Being read: they stay as long as the pointer is there.
    held: bool,
    height: i32,
}

#[derive(Clone)]
pub enum Message {
    Changed,
    Tick,
    Held(bool),
    Answer(u64),
    Dismiss(u64),
}

/// Lines a text needs. The layer has to know it before the text is laid out,
/// so its words are laid out here with letters of one width.
fn lines(report: &Report) -> usize {
    let room = if report.answer.is_some() { 46 } else { 60 };
    let mut lines = 1;
    let mut used = 0;
    for word in report.text.split_whitespace() {
        let length = word.chars().count();
        if used > 0 && used + 1 + length > room {
            lines += 1;
            used = 0;
        }
        used += length + usize::from(used > 0);
        // A word longer than a line is broken.
        lines += used.saturating_sub(1) / room;
        used = if used > room { used % room } else { used };
    }
    lines.min(LINES)
}

fn row_height(report: &Report) -> i32 {
    ROW + LINE * (lines(report) as i32 - 1)
}

impl Notices {
    pub fn new(shell: Rc<Shell>, layer: LayerHandle) -> Notices {
        Notices {
            shell,
            layer,
            until: BTreeMap::new(),
            held: false,
            height: 0,
        }
    }

    fn report(&self, report: &Report, t: &Texts) -> Element<Message> {
        let id = report.id;
        let (name, tone) = match report.weight {
            Weight::Done => ("check", Tone::Success),
            Weight::News => ("restart", Tone::AccentText),
            Weight::Problem => ("warning", Tone::Warning),
        };
        let answer = report.answer.as_ref().map(|answer| {
            let label = match answer {
                Answer::Undo(_) => t.answer_undo(),
                Answer::Start(_) => t.answer_details(),
                Answer::Reopen(..) => t.answer_reopen(),
                Answer::EndWindow(_) => t.answer_end(),
            };
            button(label).compact().on_press(Message::Answer(id))
        });
        row![
            icon(name).tone(tone),
            text(report.text.as_str())
                .max_lines(lines(report))
                .element()
                .grow(1),
        ]
        .push_some(answer)
        .push(
            icon_button("close", t.answer_close())
                .compact()
                .on_press(Message::Dismiss(id)),
        )
        .gap(12)
        .padding_each(16, 0, 10, 0)
        .height(row_height(report))
        .background(Tone::Raised)
        .border(Tone::LineStrong)
        .cut(Cut::Control)
        .key(id)
    }

    /// Fits the layer to the reports; without any it is not there at all.
    fn fit(&mut self) -> Task<Message> {
        let reports = self.shell.state.borrow().reports.clone();
        let rows: Vec<i32> = reports.iter().map(row_height).collect();
        let height = rows.iter().sum::<i32>() + GAP * (rows.len() as i32 - 1).max(0);
        if height == self.height {
            return Task::none();
        }
        let before = core::mem::replace(&mut self.height, height);
        let layer = self.layer.clone();
        let work = async move {
            if height == 0 {
                layer.set_visible(false).await;
                return;
            }
            layer.resize(NOTICE as u32, height as u32).await;
            if before == 0 {
                layer.set_visible(true).await;
            }
        };
        Task::run(move |_| work).keyed("fit")
    }

    /// Removes what has been there long enough.
    fn expire(&mut self, now: i64) -> Task<Message> {
        let reports = self.shell.state.borrow().reports.clone();
        self.until
            .retain(|id, _| reports.iter().any(|report| report.id == *id));
        for report in reports.iter().filter(|report| !report.lasts) {
            let end = now + REPORT_TIME.as_nanos() as i64;
            self.until.entry(report.id).or_insert(end);
        }
        if self.held {
            return Task::cancel("tick");
        }
        let late: Vec<u64> = self
            .until
            .iter()
            .filter(|(_, until)| **until <= now)
            .map(|(id, _)| *id)
            .collect();
        for id in late {
            self.until.remove(&id);
            self.shell.dismiss(id);
        }
        match self.until.values().min() {
            Some(next) => {
                let wait = core::time::Duration::from_nanos((next - now).max(1) as u64);
                Task::after(wait, Message::Tick).keyed("tick")
            }
            None => Task::cancel("tick"),
        }
    }
}

impl App for Notices {
    type Message = Message;

    fn start(&mut self, _: &Cx) -> Task<Message> {
        self.shell.watch.follow(Message::Changed)
    }

    fn view(&self, _: &Cx) -> Element<Message> {
        let state = self.shell.state.borrow();
        let t = Texts::new(state.locale);
        let rows = state.reports.iter().map(|report| self.report(report, &t));
        let list = column(rows).gap(GAP);
        hold(col![spacer(), list], Message::Held)
    }

    fn update(&mut self, message: Message, cx: &Cx) -> Task<Message> {
        match message {
            Message::Changed => {
                let fit = self.fit();
                return fit.and(self.expire(cx.now));
            }
            Message::Tick => return self.expire(cx.now),
            Message::Held(held) => {
                self.held = held;
                if !held {
                    // Time to look away and back.
                    for until in self.until.values_mut() {
                        *until = (*until).max(cx.now + 2_000_000_000);
                    }
                }
                return self.expire(cx.now);
            }
            Message::Answer(id) => self.shell.answer(id),
            Message::Dismiss(id) => self.shell.dismiss(id),
        }
        Task::none()
    }

    fn close_requested(&mut self, _: &Cx) -> Task<Message> {
        Task::none()
    }

    fn background(&self) -> Tone {
        Tone::Transparent
    }
}

/// Tells when the pointer comes and goes.
struct Hold<M>(fn(bool) -> M);

fn hold<M: 'static>(content: impl Into<Element<M>>, message: fn(bool) -> M) -> Element<M> {
    Element::with_children(Hold(message), [content.into()].into())
}

impl<M: 'static> Widget<M> for Hold<M> {
    type State = ();

    fn layout(
        &self,
        _: &mut (),
        children: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        cx.place(&mut children[0], limits, 0, 0)
    }

    fn paint(&self, _: &(), children: &Children<M>, cx: &mut PaintCx<'_>) {
        cx.children(children);
    }

    fn event(&self, _: &mut (), _: &mut Children<M>, event: &Event<'_>, cx: &mut EventCx<'_, M>) {
        if let Event::Hover(inside) = event {
            cx.emit((self.0)(*inside));
        }
    }

    fn takes_pointer(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn needed(text: &str, answer: Option<Answer>) -> usize {
        lines(&Report {
            id: 1,
            weight: Weight::Done,
            text: text.into(),
            answer,
            lasts: false,
            about: None,
        })
    }

    #[test]
    fn a_report_is_as_high_as_its_text() {
        let two = "Notiz „Bahnfahrt“ erstellt. Sammlung „Urlaub“ erstellt. \
                   „Bahnfahrt“ zu „Urlaub“ hinzugefügt.";
        let start = || Some(Answer::Start("monitor".into()));
        assert_eq!(needed("Gelöscht", start()), 1);
        assert_eq!(needed(two, start()), 2);
        assert_eq!(needed(&"w".repeat(100), start()), 3);
        assert_eq!(needed(&"Wort ".repeat(200), None), LINES);
        assert_eq!(needed("", None), 1);
    }
}
