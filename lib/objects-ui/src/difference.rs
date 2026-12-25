//! What changed between two texts.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::ops::Range;

use synordel_i18n::Locale;

use crate::texts::Texts;
use crate::{links, markup};

/// One replacement that turns a text into another: the part between what both
/// have in common at the beginning and at the end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    /// Bytes of the old text.
    pub range: Range<usize>,
    pub text: String,
}

/// `None` if both are the same.
pub fn change(old: &str, new: &str) -> Option<Change> {
    if old == new {
        return None;
    }
    let same = old.bytes().zip(new.bytes()).take_while(|(a, b)| a == b);
    let mut start = same.count();
    while !old.is_char_boundary(start) || !new.is_char_boundary(start) {
        start -= 1;
    }
    let (rest_old, rest_new) = (&old[start..], &new[start..]);
    let same = rest_old
        .bytes()
        .rev()
        .zip(rest_new.bytes().rev())
        .take_while(|(a, b)| a == b);
    let mut end = same.count();
    while !rest_old.is_char_boundary(rest_old.len() - end)
        || !rest_new.is_char_boundary(rest_new.len() - end)
    {
        end -= 1;
    }
    Some(Change {
        range: start..old.len() - end,
        text: rest_new[..rest_new.len() - end].into(),
    })
}

/// Applies a change. `None` if it does not fit the text.
pub fn apply(old: &str, change: &Change) -> Option<String> {
    let before = old.get(..change.range.start)?;
    let after = old.get(change.range.end..)?;
    if change.range.start > change.range.end {
        return None;
    }
    Some([before, &change.text, after].concat())
}

/// Lines that were replaced: numbers of old lines, numbers of new ones.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hunk {
    pub old: Range<usize>,
    pub new: Range<usize>,
}

/// Work above which everything between the common ends counts as one change.
const MAX_WORK: usize = 4 << 20;

/// Without the line breaks, so that a line that got another one behind it is
/// still the same.
fn split(text: &str) -> Vec<&str> {
    text.split('\n').collect()
}

/// Shortest list of replaced lines, for texts of usual size.
pub fn hunks(old: &[&str], new: &[&str]) -> Vec<Hunk> {
    let start = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let (a, b) = (&old[start..], &new[start..]);
    let same = a.iter().rev().zip(b.iter().rev());
    let end = same.take_while(|(a, b)| a == b).count();
    let (a, b) = (&a[..a.len() - end], &b[..b.len() - end]);
    if a.is_empty() && b.is_empty() {
        return Vec::new();
    }
    let width = b.len() + 1;
    if a.is_empty() || b.is_empty() || (a.len() + 1).saturating_mul(width) > MAX_WORK {
        return vec![Hunk {
            old: start..start + a.len(),
            new: start..start + b.len(),
        }];
    }
    // Longest common subsequence of the rest of both.
    let mut common = vec![0u32; (a.len() + 1) * width];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            common[i * width + j] = if a[i] == b[j] {
                common[(i + 1) * width + j + 1] + 1
            } else {
                common[(i + 1) * width + j].max(common[i * width + j + 1])
            };
        }
    }
    let mut out: Vec<Hunk> = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            (i, j) = (i + 1, j + 1);
            continue;
        }
        let (from_i, from_j) = (i, j);
        while i < a.len() || j < b.len() {
            if i < a.len() && j < b.len() && a[i] == b[j] {
                break;
            }
            let down = i < a.len()
                && (j == b.len() || common[(i + 1) * width + j] >= common[i * width + j + 1]);
            if down { i += 1 } else { j += 1 }
        }
        out.push(Hunk {
            old: start + from_i..start + i,
            new: start + from_j..start + j,
        });
    }
    out
}

/// Joins two changes of the same text. `None` if both touch the same or
/// neighbouring lines, because then only the user knows what is meant.
pub fn merge(base: &str, ours: &str, theirs: &str) -> Option<String> {
    if ours == theirs || theirs == base {
        return Some(ours.into());
    }
    if ours == base {
        return Some(theirs.into());
    }
    let (base, ours, theirs) = (split(base), split(ours), split(theirs));
    let mut all: Vec<(Hunk, &[&str])> = Vec::new();
    for (text, hunks) in [
        (&ours, hunks(&base, &ours)),
        (&theirs, hunks(&base, &theirs)),
    ] {
        all.extend(hunks.into_iter().map(|hunk| {
            let lines = &text[hunk.new.clone()];
            (hunk, lines)
        }));
    }
    all.sort_by_key(|(hunk, _)| (hunk.old.start, hunk.old.end));
    let mut out: Vec<&str> = Vec::new();
    let mut at = 0;
    let mut last: Option<(Range<usize>, &[&str])> = None;
    for (hunk, lines) in all {
        if let Some((before, same)) = &last {
            // Both did the same.
            if *before == hunk.old && *same == lines {
                continue;
            }
            if hunk.old.start <= before.end {
                return None;
            }
        }
        out.extend(&base[at..hunk.old.start]);
        out.extend(lines);
        at = hunk.old.end;
        last = Some((hunk.old, lines));
    }
    out.extend(&base[at..]);
    Some(out.join("\n"))
}

/// Longest quotation in a message.
const QUOTED: usize = 48;

/// One sentence about a change, as message of a version.
pub fn summary(old: &str, new: &str, locale: Locale) -> String {
    let t = Texts::new(locale);
    let (a, b) = (split(old), split(new));
    let hunks = hunks(&a, &b);
    let quote = |lines: &[&str]| -> Option<String> {
        lines.iter().find_map(|line| {
            let line = links::plain(line.trim_end());
            let text = line[markup::line(&line).text..].trim();
            if text.is_empty() {
                return None;
            }
            let mut short: String = text.chars().take(QUOTED).collect();
            if short.len() < text.len() {
                short.truncate(short.trim_end().len());
                short.push('…');
            }
            Some(short)
        })
    };
    let added: Vec<&str> = hunks
        .iter()
        .flat_map(|h| b[h.new.clone()].to_vec())
        .collect();
    let removed: Vec<&str> = hunks
        .iter()
        .flat_map(|h| a[h.old.clone()].to_vec())
        .collect();
    if new.trim().is_empty() && !old.trim().is_empty() {
        return t.summary_emptied().into();
    }
    match (quote(&added), quote(&removed)) {
        (Some(text), None) => t.summary_added(text),
        (None, Some(text)) => t.summary_removed(text),
        (Some(text), Some(_)) => t.summary_changed(text),
        (None, None) => t.summary_format().into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use synordel_i18n::Language;

    #[test]
    fn the_changed_part() {
        let check = |old: &str, new: &str| {
            let Some(change) = change(old, new) else {
                return assert_eq!(old, new);
            };
            assert_eq!(apply(old, &change).unwrap(), new);
        };
        let samples = [
            "", "a", "aa", "aaa", "ä", "ö", "äö", "xäöy", "a\nb", "€", "\u{20ad}", "a€",
        ];
        for old in samples {
            for new in samples {
                check(old, new);
            }
        }
        assert_eq!(
            change("eins drei", "eins zwei drei").unwrap(),
            Change {
                range: 5..5,
                text: "zwei ".into()
            }
        );
        let far = Change {
            range: 3..9,
            text: "x".into(),
        };
        assert_eq!(apply("kurz", &far), None);
        assert_eq!(
            apply(
                "ä",
                &Change {
                    range: 1..1,
                    text: "x".into()
                }
            ),
            None
        );
    }

    #[test]
    fn changes_of_different_places_are_joined() {
        let base = "eins\nzwei\ndrei\nvier\nfünf\n";
        let ours = "eins!\nzwei\ndrei\nvier\nfünf\n";
        let theirs = "eins\nzwei\ndrei\nfünf\nsechs\n";
        assert_eq!(
            merge(base, ours, theirs).unwrap(),
            "eins!\nzwei\ndrei\nfünf\nsechs\n"
        );
        assert_eq!(
            merge(base, theirs, ours).unwrap(),
            "eins!\nzwei\ndrei\nfünf\nsechs\n"
        );
        assert_eq!(merge(base, ours, base).unwrap(), ours);
        assert_eq!(merge(base, base, theirs).unwrap(), theirs);
        assert_eq!(merge(base, ours, ours).unwrap(), ours);
        // The same line, and lines next to each other.
        assert_eq!(merge(base, ours, "EINS\nzwei\ndrei\nvier\nfünf\n"), None);
        assert_eq!(merge(base, ours, "eins\nZWEI\ndrei\nvier\nfünf\n"), None);
        // Two additions at the end.
        assert_eq!(merge("a\n", "a\nb\n", "a\nc\n"), None);
    }

    /// Whatever one side alone has changed is in the result.
    #[test]
    fn random_changes() {
        let mut seed = 0x1234_5678_9ABC_DEFFu64;
        let mut random = move |limit: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % limit as u64) as usize
        };
        let mut joined = 0;
        for _ in 0..3000 {
            let base: Vec<String> = (0..random(12))
                .map(|_| alloc::format!("{}\n", random(6)))
                .collect();
            let mut edit = |mark: &str| {
                let mut lines = base.clone();
                for _ in 0..1 + random(2) {
                    let at = random(lines.len() + 1);
                    match random(3) {
                        0 => lines.insert(at, alloc::format!("{mark}{}\n", random(9))),
                        1 if at < lines.len() => _ = lines.remove(at),
                        _ if at < lines.len() => lines[at] = alloc::format!("{mark}\n"),
                        _ => {}
                    }
                }
                lines.concat()
            };
            let (ours, theirs) = (edit("a"), edit("b"));
            let base = base.concat();
            let (a, b) = (split(&base), split(&ours));
            // The hunks alone make the new text from the old one.
            let mut again: Vec<&str> = Vec::new();
            let mut at = 0;
            for hunk in hunks(&a, &b) {
                again.extend(&a[at..hunk.old.start]);
                again.extend(&b[hunk.new]);
                at = hunk.old.end;
            }
            again.extend(&a[at..]);
            assert_eq!(again.join("\n"), ours);
            if let Some(both) = merge(&base, &ours, &theirs) {
                joined += 1;
                assert_eq!(both.matches('a').count(), ours.matches('a').count());
                assert_eq!(both.matches('b').count(), theirs.matches('b').count());
            }
        }
        assert!(joined > 300, "{joined}");
    }

    #[test]
    fn sentences_about_changes() {
        let de = Locale::new(Language::German);
        let say = |old, new| summary(old, new, de);
        assert_eq!(
            say("a\n", "a\n- [ ] Milch kaufen\n"),
            "Ergänzt: „Milch kaufen“"
        );
        assert_eq!(say("a\nb\n", "a\n"), "Entfernt: „b“");
        assert_eq!(say("a\nb\n", "a\nc\n"), "Geändert: „c“");
        assert_eq!(say("a\nb\n", ""), "Text geleert");
        // A line break behind the last line does not change it.
        assert_eq!(say("a", "a\nb"), "Ergänzt: „b“");
        assert_eq!(say("", "a"), "Ergänzt: „a“");
        assert_eq!(say("a\n", "a\n\n"), "Leerzeilen geändert");
        let long = say("", &"sehr lang ".repeat(20));
        assert!(long.ends_with("…“") && long.chars().count() < 70, "{long}");
    }
}
