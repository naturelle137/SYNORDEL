//! The system log with search.

use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::time::Duration;

use synordel_appkit::ui::*;
use synordel_appkit::{LogLevel, LogLine};

use super::Message as Parent;
use crate::model::Model;
use crate::source::Source;
use crate::texts::Texts;

/// Time between two looks at the log while it is shown.
const PERIOD: Duration = Duration::from_millis(1000);
const ROW: i32 = 24;

#[derive(Clone, Debug)]
pub enum Message {
    Lines(Option<Vec<String>>),
    Look,
    Search(String),
    /// The keyboard goes to the search.
    Find,
    Source(usize),
    Level(usize),
    Follow(bool),
    Select(Selection),
    Copy,
    ShowAll,
}

pub struct LogView {
    lines: Rc<Vec<LogLine>>,
    /// Those that match, in the order of the log.
    shown: Rc<Vec<LogLine>>,
    /// Everybody who has written, for the choice.
    sources: Vec<String>,
    search: String,
    source: Option<String>,
    level: LogLevel,
    follow: bool,
    selection: Selection,
}

impl Default for LogView {
    fn default() -> Self {
        LogView {
            lines: Rc::default(),
            shown: Rc::default(),
            sources: Vec::new(),
            search: String::new(),
            source: None,
            level: LogLevel::Info,
            follow: true,
            selection: Selection::none(),
        }
    }
}

const LEVELS: [LogLevel; 3] = [LogLevel::Info, LogLevel::Warning, LogLevel::Error];

/// Seconds since the start with thousandths, as in the serial log.
fn time_text(line: &LogLine) -> String {
    line.time.map_or(String::new(), |time| {
        alloc::format!("{}.{:03}", time.as_secs(), time.subsec_millis())
    })
}

fn line_text(line: &LogLine) -> String {
    alloc::format!("{} {}: {}", time_text(line), line.source, line.text)
}

impl LogView {
    /// Task that reads the newest lines.
    pub fn read(source: &dyn Source) -> Task<Parent> {
        let lines = |lines| Parent::Log(Message::Lines(lines));
        Task::perform(source.log(), lines).keyed("log")
    }

    fn filter(&mut self) {
        let words: Vec<String> = self
            .search
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        let matches = |line: &&LogLine| {
            let found = |word: &String| {
                line.text.to_lowercase().contains(word) || line.source.contains(word.as_str())
            };
            line.level <= self.level
                && self
                    .source
                    .as_ref()
                    .is_none_or(|source| *source == line.source)
                && words.iter().all(found)
        };
        let shown: Vec<LogLine> = self.lines.iter().filter(matches).cloned().collect();
        let same = *self.shown == shown;
        if !same {
            // Rows are counted from the start, which moves when lines leave.
            self.selection = Selection::none();
            self.shown = Rc::new(shown);
        }
        if self.follow && !self.shown.is_empty() {
            self.selection = Selection::none();
            // Moves the view to the end without selecting anything.
            self.selection.set_caret(self.shown.len() - 1);
        }
    }

    pub fn update(
        &mut self,
        message: Message,
        is_shown: bool,
        source: &dyn Source,
        cx: &Cx,
    ) -> Task<Parent> {
        match message {
            Message::Lines(lines) => {
                let again = match is_shown {
                    true => Task::after(PERIOD, Parent::Log(Message::Look)).keyed("log"),
                    false => Task::none(),
                };
                let Some(lines) = lines else {
                    return again;
                };
                let lines: Vec<LogLine> = lines.iter().map(|line| LogLine::parse(line)).collect();
                // Whoever has selected something reads it: nothing moves then.
                if self.selection.is_empty() && *self.lines != lines {
                    self.lines = Rc::new(lines);
                    let mut sources: Vec<String> = self
                        .lines
                        .iter()
                        .filter(|line| !line.source.is_empty())
                        .map(|line| line.source.clone())
                        .collect();
                    sources.sort_unstable();
                    sources.dedup();
                    self.sources = sources;
                    self.filter();
                }
                return again;
            }
            Message::Look if is_shown => return LogView::read(source),
            Message::Look => {}
            Message::Search(search) => {
                self.search = search;
                self.selection = Selection::none();
                self.filter();
            }
            Message::Find => return Task::focus("log-search"),
            Message::Source(index) => {
                self.source = index
                    .checked_sub(1)
                    .and_then(|i| self.sources.get(i).cloned());
                self.selection = Selection::none();
                self.filter();
            }
            Message::Level(index) => {
                self.level = LEVELS.get(index).copied().unwrap_or(LogLevel::Info);
                self.selection = Selection::none();
                self.filter();
            }
            Message::Follow(follow) => {
                self.follow = follow;
                self.filter();
            }
            Message::Select(selection) => {
                self.follow = false;
                self.selection = selection;
            }
            Message::Copy => {
                let selected = self
                    .selection
                    .iter()
                    .filter_map(|index| self.shown.get(index));
                let mut lines: Vec<String> = selected.map(line_text).collect();
                if lines.is_empty() {
                    lines = self.shown.iter().map(line_text).collect();
                }
                let report = Texts::new(cx.locale).log_copied(lines.len() as i64);
                let toast = Toast::new(report).duration(Duration::from_secs(3));
                return Task::copy(lines.join("\n")).and(Task::toast(toast));
            }
            Message::ShowAll => {
                self.search.clear();
                self.source = None;
                self.level = LogLevel::Info;
                self.filter();
            }
        }
        Task::none()
    }

    pub fn view(&self, cx: &Cx, _: &Model) -> Element<Parent> {
        let t = Texts::new(cx.locale);
        let sources = [t.log_all_sources().to_string()]
            .into_iter()
            .chain(self.sources.clone());
        let source = self.source.as_ref().and_then(|source| {
            let index = self.sources.iter().position(|other| other == source)?;
            Some(index + 1)
        });
        let level = LEVELS
            .iter()
            .position(|level| *level == self.level)
            .unwrap_or(0);
        let wide = cx.width >= 900;
        let bar = row![
            text_field(self.search.as_str())
                .icon("search")
                .placeholder(t.log_filter())
                .clearable(t.log_show_all())
                .on_input(|text| Parent::Log(Message::Search(text)))
                .id("log-search")
                .min_width(120)
                .grow(1),
            select(sources, source.unwrap_or(0))
                .on_select(|index| Parent::Log(Message::Source(index)))
                .width(if wide { 180 } else { 140 }),
            segmented([t.log_all(), t.log_warnings(), t.log_errors()], level)
                .on_select(|index| Parent::Log(Message::Level(index))),
            toggle(t.log_follow(), self.follow)
                .on_change(|follow| Parent::Log(Message::Follow(follow))),
            button(t.log_copy())
                .quiet()
                .on_press(Parent::Log(Message::Copy)),
        ]
        .gap(12)
        .padding_xy(12, 8);
        if self.shown.is_empty() && !self.lines.is_empty() {
            let all = button(t.log_show_all()).on_press(Parent::Log(Message::ShowAll));
            let nothing = empty_state("discovery", t.log_nothing())
                .hint(t.log_nothing_hint())
                .action(all);
            return col![bar, divider(), nothing.grow(1)].into();
        }
        let shown = self.shown.clone();
        let lines = list(self.shown.len(), move |row| {
            let empty = LogLine::parse("");
            let line = shown.get(row.index).unwrap_or(&empty);
            let (mark, tone) = match line.level {
                LogLevel::Error => (Some("error"), Tone::Danger),
                LogLevel::Warning => (Some("warning"), Tone::Warning),
                LogLevel::Info => (None, Tone::Text),
            };
            let mark: Element<Parent> = match mark {
                Some(name) => icon(name).size(14).tone(tone).into(),
                None => text("").width(14).shrink(false),
            };
            let mono = |content: &str| text(content).role(TextRole::Mono);
            row![
                mono(&time_text(line))
                    .tone(Tone::TextSecondary)
                    .right()
                    .width(76)
                    .shrink(false),
                mark,
                mono(&line.source)
                    .tone(Tone::AccentText)
                    // `object-space#14`
                    .width(128)
                    .shrink(false),
                mono(&line.text).tone(tone).element().grow(1),
            ]
            .gap(8)
            .padding_xy(12, 0)
        })
        .row_height(ROW)
        .label(t.tab_log())
        .multiple()
        .selection(&self.selection)
        .on_select(|selection| Parent::Log(Message::Select(selection)))
        .element()
        .shortcut(Shortcut::ctrl('c'), Parent::Log(Message::Copy))
        .grow(1);
        // Long lines are cut in the list and whole below it.
        let whole = (self.selection.len() == 1)
            .then(|| self.selection.iter().next())
            .flatten()
            .and_then(|index| self.shown.get(index))
            .map(|line| {
                text(line.text.as_str())
                    .role(TextRole::Mono)
                    .wrap()
                    .max_lines(6)
                    .selectable()
                    .padding_xy(16, 10)
                    .background(Tone::Plane)
            });
        col![bar, divider(), lines]
            .push_some(whole)
            .element()
            .shortcut(Shortcut::ctrl('f'), Parent::Log(Message::Find))
    }
}
