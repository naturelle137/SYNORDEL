//! Splits a line into its parts. Never fails: colours and completion need the
//! parts of a line that is still being written.

use alloc::string::String;
use alloc::vec::Vec;

use super::{Span, is_name};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenKind {
    Bar,
    /// Behind the name of a variable at the start of the line.
    Equals,
    /// `name:` in front of a value, with the colon.
    Label,
    Word,
    /// In quotes; `closed` tells whether the second one is there.
    Text {
        closed: bool,
    },
    /// `$name`
    Variable,
    /// Between the values of a list, without space around it.
    Comma,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
    /// Without quotes, colon or `$`.
    pub text: String,
}

struct Lexer<'a> {
    line: &'a str,
    at: usize,
    tokens: Vec<Token>,
}

impl Lexer<'_> {
    fn peek(&self) -> Option<char> {
        self.line[self.at..].chars().next()
    }

    fn push(&mut self, kind: TokenKind, start: usize, text: String) {
        self.tokens.push(Token {
            kind,
            span: start..self.at,
            text,
        });
    }

    fn single(&mut self, kind: TokenKind, c: char) {
        let start = self.at;
        self.at += c.len_utf8();
        self.push(kind, start, String::from(c));
    }

    fn quoted(&mut self, quote: char) {
        let start = self.at;
        self.at += quote.len_utf8();
        // German quotes from another program are quotes, too.
        let end = match quote {
            '„' => '“',
            '“' => '”',
            other => other,
        };
        let mut text = String::new();
        let mut closed = false;
        while let Some(c) = self.peek() {
            self.at += c.len_utf8();
            if c == end {
                closed = true;
                break;
            }
            if c != '\\' {
                text.push(c);
                continue;
            }
            let Some(escaped) = self.peek() else {
                break;
            };
            self.at += escaped.len_utf8();
            text.push(match escaped {
                'n' => '\n',
                't' => '\t',
                other => other,
            });
        }
        self.push(TokenKind::Text { closed }, start, text);
    }

    fn word(&mut self) {
        let start = self.at;
        while let Some(c) = self.peek() {
            if c.is_whitespace() || matches!(c, '|' | '"' | '„' | '“') {
                break;
            }
            let rest = &self.line[self.at + c.len_utf8()..];
            // A comma at the end of a word belongs to a sentence.
            let ends = |rest: &str| rest.chars().next().is_none_or(char::is_whitespace);
            if c == ',' && !ends(rest) && self.at > start {
                break;
            }
            self.at += c.len_utf8();
            // `kind:text/note`, but not `12:30`.
            if c == ':' && is_name(&self.line[start..self.at - 1]) {
                let name = self.line[start..self.at - 1].into();
                return self.push(TokenKind::Label, start, name);
            }
        }
        let text = self.line[start..self.at].into();
        self.push(TokenKind::Word, start, text);
    }

    fn variable(&mut self) {
        let start = self.at;
        self.at += 1;
        while let Some(c) = self.peek().filter(|c| c.is_alphanumeric() || *c == '_') {
            self.at += c.len_utf8();
        }
        let text = self.line[start + 1..self.at].into();
        self.push(TokenKind::Variable, start, text);
    }

    fn is_after_first_word(&self) -> bool {
        matches!(self.tokens.as_slice(), [token] if token.kind == TokenKind::Word && is_name(&token.text))
    }
}

/// The parts of a line in their order.
pub fn tokens(line: &str) -> Vec<Token> {
    let mut lexer = Lexer {
        line,
        at: 0,
        tokens: Vec::new(),
    };
    while let Some(c) = lexer.peek() {
        let start = lexer.at;
        match c {
            c if c.is_whitespace() => lexer.at += c.len_utf8(),
            '|' => lexer.single(TokenKind::Bar, c),
            '=' if lexer.is_after_first_word() && !line[start + 1..].starts_with('=') => {
                lexer.single(TokenKind::Equals, c);
            }
            // The word before has left it because a value follows.
            ',' if lexer.tokens.last().is_some_and(|t| t.span.end == start) => {
                lexer.single(TokenKind::Comma, c);
            }
            '"' | '„' | '“' => lexer.quoted(c),
            '$' => lexer.variable(),
            _ => lexer.word(),
        }
    }
    lexer.tokens
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(line: &str) -> Vec<(TokenKind, String)> {
        let tokens = tokens(line);
        tokens.into_iter().map(|t| (t.kind, t.text)).collect()
    }

    #[test]
    fn parts_of_a_chain() {
        use TokenKind::*;
        let line = "x = objects kind:text/note \"zwei Wörter\" | take 5";
        let expected = [
            (Word, "x"),
            (Equals, "="),
            (Word, "objects"),
            (Label, "kind"),
            (Word, "text/note"),
            (Text { closed: true }, "zwei Wörter"),
            (Bar, "|"),
            (Word, "take"),
            (Word, "5"),
        ];
        assert_eq!(
            kinds(line),
            expected.map(|(kind, text)| (kind, text.into()))
        );
        let names: Vec<_> = tokens(line)
            .into_iter()
            .map(|t| line[t.span].into())
            .collect();
        let names: Vec<String> = names;
        assert_eq!(names[5], "\"zwei Wörter\"");
        assert_eq!(names[3], "kind:");
    }

    #[test]
    fn lists_times_and_sentences() {
        use TokenKind::*;
        let list = [
            (Word, "a"),
            (Comma, ","),
            (Text { closed: true }, "b c"),
            (Comma, ","),
            (Variable, "d"),
        ];
        assert_eq!(
            kinds("a,\"b c\",$d"),
            list.map(|(kind, text)| (kind, text.into()))
        );
        assert_eq!(kinds("12:30"), [(Word, "12:30".into())]);
        assert_eq!(
            kinds("Hallo, Welt"),
            [(Word, "Hallo,".into()), (Word, "Welt".into())]
        );
        // `=` is special only behind the first word.
        assert_eq!(kinds("where size = 5")[2], (Word, "=".into()));
        assert_eq!(kinds("a == b")[1], (Word, "==".into()));
    }

    #[test]
    fn quotes() {
        let text = |line| tokens(line)[0].text.clone();
        assert_eq!(text(r#""a \"b\" \\ \n""#), "a \"b\" \\ \n");
        assert_eq!(text("„so“"), "so");
        assert_eq!(
            kinds("\"offen"),
            [(TokenKind::Text { closed: false }, "offen".into())]
        );
        assert_eq!(
            kinds("\"a\\"),
            [(TokenKind::Text { closed: false }, "a".into())]
        );
    }

    /// Every byte belongs to exactly one part or is a space, for any input.
    #[test]
    fn nothing_is_lost() {
        let pieces = [
            "a", "ä", ":", ",", "|", "\"", "$", "=", " ", "\\", "„", "“", "1", ".", "名",
        ];
        let mut seed = 7u32;
        for _ in 0..20_000 {
            let mut line = String::new();
            for _ in 0..seed % 12 {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                line.push_str(pieces[(seed >> 16) as usize % pieces.len()]);
            }
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let mut at = 0;
            for token in tokens(&line) {
                assert!(line[at..token.span.start].trim().is_empty(), "{line:?}");
                assert!(!token.span.is_empty(), "{line:?}");
                at = token.span.end;
            }
            assert!(line[at..].trim().is_empty(), "{line:?}");
            let _ = super::super::parse(&line);
        }
    }
}
