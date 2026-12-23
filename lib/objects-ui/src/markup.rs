//! Light structure in plain text: headings, lists, tasks, quotes, bold and
//! code, written like Markdown and styled where they stand. Items, tasks and
//! quotes show a sign instead of their characters.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;

use synordel_appkit::ui::{Mark, Sign, TextRole, Tone};

/// What a line is, by its beginning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Plain,
    /// 1 to 3.
    Heading(usize),
    Item,
    /// Number of the item.
    Numbered(u32),
    /// Whether it is done.
    Task(bool),
    Quote,
}

/// A line taken apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Line {
    pub kind: Kind,
    /// Spaces before.
    pub indent: usize,
    /// Where the text begins, behind the marker.
    pub text: usize,
}

pub fn line(line: &str) -> Line {
    let indent = line.len() - line.trim_start_matches([' ', '\t']).len();
    let rest = &line[indent..];
    let found = |kind, marker: usize| Line {
        kind,
        indent,
        text: indent + marker,
    };
    let hashes = rest.bytes().take_while(|b| *b == b'#').count();
    if (1..=3).contains(&hashes) && rest[hashes..].starts_with(' ') {
        return found(Kind::Heading(hashes), hashes + 1);
    }
    if let Some(item) = rest.strip_prefix("- ").or_else(|| rest.strip_prefix("* ")) {
        for (mark, done) in [("[ ]", false), ("[x]", true), ("[X]", true)] {
            // At the very end the space may be missing.
            if let Some(after) = item.strip_prefix(mark)
                && (after.is_empty() || after.starts_with(' '))
            {
                return found(Kind::Task(done), (6).min(rest.len()));
            }
        }
        return found(Kind::Item, 2);
    }
    if rest.starts_with("> ") {
        return found(Kind::Quote, 2);
    }
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if (1..=6).contains(&digits) && rest[digits..].starts_with(". ") {
        let number = rest[..digits].parse().unwrap_or(1);
        return found(Kind::Numbered(number), digits + 2);
    }
    found(Kind::Plain, 0)
}

fn mark(range: Range<usize>, role: Option<TextRole>, tone: Option<Tone>) -> Mark {
    Mark {
        range,
        role,
        tone,
        sign: None,
    }
}

fn sign(range: Range<usize>, sign: Sign) -> Mark {
    Mark {
        // Not much more room than the sign needs.
        role: Some(TextRole::Small),
        sign: Some(sign),
        ..mark(range, None, None)
    }
}

/// Styles for `EditorView::styled`.
pub fn styles(text: &str) -> Vec<Mark> {
    let mut marks = Vec::new();
    let line = line(text);
    let (start, body) = (line.indent, line.text);
    let whole = |marks: &mut Vec<Mark>, role, tone| {
        marks.push(mark(start..body, Some(role), Some(Tone::TextDisabled)));
        marks.push(mark(body..text.len(), Some(role), tone));
    };
    let mut tone = None;
    match line.kind {
        Kind::Heading(1) => {
            whole(&mut marks, TextRole::Title, None);
            return marks;
        }
        Kind::Heading(2) => {
            whole(&mut marks, TextRole::Heading, None);
            return marks;
        }
        Kind::Heading(_) => {
            whole(&mut marks, TextRole::Strong, Some(Tone::TextSecondary));
            return marks;
        }
        Kind::Item => marks.push(Mark {
            role: None,
            ..sign(start..body, Sign::Bullet)
        }),
        Kind::Numbered(_) => marks.push(mark(start..body, None, Some(Tone::AccentText))),
        Kind::Task(done) => {
            marks.push(sign(start..body, Sign::Box { ticked: done }));
            if done {
                tone = Some(Tone::TextDisabled);
            }
        }
        Kind::Quote => {
            marks.push(sign(start..body, Sign::Bar));
            tone = Some(Tone::TextSecondary);
        }
        Kind::Plain => {}
    }
    inline(text, body, tone, &mut marks);
    marks
}

/// Bold and code from `from` on; `tone` for everything else.
fn inline(text: &str, from: usize, tone: Option<Tone>, marks: &mut Vec<Mark>) {
    let plain = |marks: &mut Vec<Mark>, range: Range<usize>| {
        if tone.is_some() && !range.is_empty() {
            marks.push(mark(range, None, tone));
        }
    };
    let mut at = from;
    let mut done = from;
    while let Some(found) = text[at..].find(['*', '`']) {
        let open = at + found;
        let (sign, role) = if text[open..].starts_with("**") {
            ("**", TextRole::Strong)
        } else if text[open..].starts_with('`') {
            ("`", TextRole::Mono)
        } else {
            at = open + 1;
            continue;
        };
        let inner = open + sign.len();
        let Some(length) = text[inner..].find(sign).filter(|length| *length > 0) else {
            at = inner;
            continue;
        };
        let close = inner + length;
        plain(marks, done..open);
        marks.push(mark(open..inner, None, Some(Tone::TextDisabled)));
        marks.push(mark(inner..close, Some(role), tone));
        marks.push(mark(
            close..close + sign.len(),
            None,
            Some(Tone::TextDisabled),
        ));
        at = close + sign.len();
        done = at;
    }
    plain(marks, done..text.len());
}

/// What Enter does at the end of a line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Next {
    Nothing,
    /// The new line starts with this.
    Continue(String),
    /// An empty item: the list ends, the marker goes.
    End,
}

pub fn after_enter(before: &str) -> Next {
    let line = line(before);
    let marker = match line.kind {
        Kind::Item => before[line.indent..line.text].into(),
        Kind::Task(_) => String::from("- [ ] "),
        Kind::Numbered(number) => format!("{}. ", number.saturating_add(1)),
        Kind::Quote => String::from("> "),
        Kind::Plain | Kind::Heading(_) => return Next::Nothing,
    };
    if before[line.text..].trim().is_empty() {
        Next::End
    } else {
        Next::Continue(marker)
    }
}

/// Gives a line another beginning, or takes it away if it has that one.
pub fn toggled(text: &str, kind: Kind) -> String {
    let line = line(text);
    let same = match (line.kind, kind) {
        (Kind::Task(_), Kind::Task(_)) | (Kind::Numbered(_), Kind::Numbered(_)) => true,
        (a, b) => a == b,
    };
    let marker = match kind {
        _ if same => String::new(),
        Kind::Plain => String::new(),
        Kind::Heading(level) => format!("{} ", "#".repeat(level)),
        Kind::Item => "- ".into(),
        Kind::Numbered(number) => format!("{number}. "),
        Kind::Task(done) => if done { "- [x] " } else { "- [ ] " }.into(),
        Kind::Quote => "> ".into(),
    };
    format!("{}{marker}{}", &text[..line.indent], &text[line.text..])
}

/// Ticks a task or takes the tick away; makes a task of any other line.
pub fn ticked(text: &str) -> String {
    match line(text).kind {
        Kind::Task(done) => {
            let at = line(text).indent + 3;
            let sign = if done { " " } else { "x" };
            format!("{}{sign}{}", &text[..at], &text[at + 1..])
        }
        _ => toggled(text, Kind::Task(false)),
    }
}

/// First line without its marker, for a name. `None` if there is none.
pub fn title(text: &str) -> Option<String> {
    /// Longer lines are cut at a word.
    const LONGEST: usize = 60;
    let first = text.lines().find(|line| !line.trim().is_empty())?;
    let first = first[line(first).text..].trim();
    let name: String = first
        .chars()
        .filter(|c| !c.is_control() && *c != '*' && *c != '`')
        .collect();
    if name.chars().count() <= LONGEST {
        return (!name.is_empty()).then_some(name);
    }
    let cut: String = name.chars().take(LONGEST).collect();
    let word = cut.rfind(' ').filter(|at| *at > LONGEST / 2);
    Some(format!("{} …", cut[..word.unwrap_or(cut.len())].trim_end()))
}

/// Text without markers, as a preview in one paragraph.
pub fn flat(text: &str, longest: usize) -> String {
    let mut out = String::new();
    for source in text.lines() {
        let body = source[line(source).text..].trim();
        if body.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push_str(" · ");
        }
        out.extend(body.chars().filter(|c| *c != '*' && *c != '`'));
        if out.len() >= longest {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beginnings_of_lines() {
        let kind = |text| line(text).kind;
        assert_eq!(kind("# Titel"), Kind::Heading(1));
        assert_eq!(kind("#Titel"), Kind::Plain);
        assert_eq!(kind("#### zu tief"), Kind::Plain);
        assert_eq!(kind("  - Punkt"), Kind::Item);
        assert_eq!(kind("- [ ] offen"), Kind::Task(false));
        assert_eq!(kind("- [x]"), Kind::Task(true));
        assert_eq!(kind("- [y] kein Haken"), Kind::Item);
        assert_eq!(kind("12. zwölf"), Kind::Numbered(12));
        assert_eq!(kind("1.5 Liter"), Kind::Plain);
        assert_eq!(kind(""), Kind::Plain);
        assert_eq!(line("  - [x] ä").text, 8);
    }

    /// The editor needs marks in order, without overlaps, on borders of
    /// characters.
    #[test]
    fn marks_are_well_formed() {
        let samples = [
            "# Größe **fett**",
            "- [x] **ä** und `code` und **offen",
            "- [ ]",
            "**a**`b`**c**",
            "****",
            "``",
            "* * *",
            "> „Zitat“ `ü`",
            "a*b*c **d e** f",
            "",
            "- ",
        ];
        for text in samples {
            let mut end = 0;
            for mark in styles(text) {
                assert!(mark.range.start >= end, "{text}: {mark:?}");
                end = mark.range.end;
                assert!(text.get(mark.range.clone()).is_some(), "{text}: {mark:?}");
            }
        }
    }

    #[test]
    fn lists_go_on_and_end() {
        assert_eq!(after_enter("- Milch"), Next::Continue("- ".into()));
        assert_eq!(after_enter("- [x] Brot"), Next::Continue("- [ ] ".into()));
        assert_eq!(after_enter("  9. neun"), Next::Continue("10. ".into()));
        assert_eq!(after_enter("- "), Next::End);
        assert_eq!(after_enter("- [ ] "), Next::End);
        assert_eq!(after_enter("Text"), Next::Nothing);
    }

    #[test]
    fn ticks_and_toggles() {
        assert_eq!(ticked("- [ ] Milch"), "- [x] Milch");
        assert_eq!(ticked("  - [x] Milch"), "  - [ ] Milch");
        assert_eq!(ticked("Milch"), "- [ ] Milch");
        assert_eq!(toggled("- Milch", Kind::Heading(1)), "# Milch");
        assert_eq!(toggled("# Milch", Kind::Heading(1)), "Milch");
        assert_eq!(toggled("- Milch", Kind::Task(false)), "- [ ] Milch");
    }

    #[test]
    fn names_and_previews() {
        assert_eq!(
            title("\n\n# **Reise** nach Rom\nText"),
            Some("Reise nach Rom".into())
        );
        assert_eq!(title(" \n- "), None);
        let long = title(&"Wort ".repeat(40)).unwrap();
        assert!(
            long.ends_with("Wort …") && long.chars().count() <= 62,
            "{long}"
        );
        assert_eq!(flat("# A\n\n- b\n- [ ] c", 100), "A · b · c");
    }
}
