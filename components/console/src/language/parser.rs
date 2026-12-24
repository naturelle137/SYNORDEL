//! From the parts of a line to its commands.

use alloc::string::String;
use alloc::vec::Vec;

use super::{
    Argument, Command, Line, Mistake, Problem, Source, Span, Token, TokenKind, Value, is_name,
    tokens,
};

/// The word in front of a chain that shall only be described.
pub const PREVIEW: [&str; 2] = ["preview", "vorschau"];

struct Parser<'a> {
    line: &'a str,
    tokens: &'a [Token],
}

fn problem<T>(mistake: Mistake, span: Span) -> Result<T, Problem> {
    Err(Problem { mistake, span })
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&'a Token> {
        self.tokens.first()
    }

    fn next(&mut self) -> Option<&'a Token> {
        let (first, rest) = self.tokens.split_first()?;
        self.tokens = rest;
        Some(first)
    }

    fn end(&self) -> Span {
        self.line.len()..self.line.len()
    }

    fn single(&self, token: &Token) -> Result<Value, Problem> {
        match token.kind {
            TokenKind::Word => Ok(Value::Word(token.text.clone())),
            TokenKind::Text { closed: true } => Ok(Value::Text(token.text.clone())),
            TokenKind::Text { closed: false } => problem(Mistake::OpenQuote, token.span.clone()),
            TokenKind::Variable if token.text.is_empty() => {
                problem(Mistake::NoVariable, token.span.clone())
            }
            TokenKind::Variable => Ok(Value::Variable(token.text.clone())),
            _ => problem(Mistake::NoValue, token.span.clone()),
        }
    }

    /// One value, or several with commas between them.
    fn value(&mut self, first: &Token) -> Result<(Value, Span), Problem> {
        let mut values = Vec::from([self.single(first)?]);
        let mut span = first.span.clone();
        while let Some(comma) = self.peek().filter(|t| t.kind == TokenKind::Comma) {
            self.next();
            let Some(token) = self.next() else {
                return problem(Mistake::NoValue, comma.span.clone());
            };
            values.push(self.single(token)?);
            span.end = token.span.end;
        }
        if values.len() == 1 {
            return Ok((values.remove(0), span));
        }
        let source = String::from(&self.line[span.clone()]);
        Ok((Value::List(values, source), span))
    }

    fn argument(&mut self) -> Result<Argument, Problem> {
        let first = self.next().ok_or(Problem {
            mistake: Mistake::NoValue,
            span: self.end(),
        })?;
        if first.kind != TokenKind::Label {
            let (value, span) = self.value(first)?;
            return Ok(Argument {
                name: None,
                value,
                span,
            });
        }
        // The value follows directly or after a space.
        let value = self.next().filter(|token| token.kind != TokenKind::Bar);
        let Some(value) = value else {
            return problem(Mistake::NoValue, first.span.clone());
        };
        let (value, span) = self.value(value)?;
        Ok(Argument {
            name: Some((first.text.clone(), first.span.clone())),
            value,
            span: first.span.start..span.end,
        })
    }

    fn command(&mut self) -> Result<Command, Problem> {
        let Some(name) = self.next() else {
            return problem(Mistake::NoCommand, self.end());
        };
        match name.kind {
            TokenKind::Bar => return problem(Mistake::NoCommand, name.span.clone()),
            TokenKind::Word if is_name(&name.text) => {}
            TokenKind::Text { closed: false } => {
                return problem(Mistake::OpenQuote, name.span.clone());
            }
            _ => return problem(Mistake::NotAName, name.span.clone()),
        }
        let mut arguments = Vec::new();
        while self
            .peek()
            .is_some_and(|token| token.kind != TokenKind::Bar)
        {
            arguments.push(self.argument()?);
        }
        Ok(Command {
            name: name.text.to_lowercase(),
            name_span: name.span.clone(),
            arguments,
        })
    }
}

/// Reads a line. `None` if there is nothing in it.
pub fn parse(line: &str) -> Result<Option<Line>, Problem> {
    let tokens = tokens(line);
    let mut parser = Parser {
        line,
        tokens: &tokens,
    };
    if tokens.is_empty() {
        return Ok(None);
    }
    let mut assign = None;
    if let [name, equals, rest @ ..] = parser.tokens
        && equals.kind == TokenKind::Equals
    {
        assign = Some((name.text.clone(), name.span.clone()));
        parser.tokens = rest;
    }
    let is_preview = |token: &Token| {
        let word = token.text.to_lowercase();
        token.kind == TokenKind::Word && PREVIEW.contains(&word.as_str())
    };
    let preview = parser.peek().is_some_and(is_preview);
    if preview {
        parser.next();
    }
    let mut source = Source::None;
    let mut commands = Vec::new();
    if let Some(variable) = parser.peek().filter(|t| t.kind == TokenKind::Variable) {
        parser.single(variable)?;
        parser.next();
        source = Source::Variable(variable.text.clone(), variable.span.clone());
    } else {
        commands.push(parser.command()?);
    }
    while let Some(bar) = parser.next() {
        if bar.kind != TokenKind::Bar {
            return problem(Mistake::NotAName, bar.span.clone());
        }
        if parser.peek().is_none() {
            return problem(Mistake::NoCommand, bar.span.clone());
        }
        commands.push(parser.command()?);
    }
    Ok(Some(Line {
        assign,
        preview,
        source,
        commands,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::language::quote;

    fn good(line: &str) -> Line {
        parse(line).unwrap().unwrap()
    }

    fn mistake(line: &str) -> (Mistake, &str) {
        let problem = parse(line).unwrap_err();
        (problem.mistake, &line[problem.span])
    }

    #[test]
    fn a_chain_of_commands() {
        let line = good("objects kind:text/note | sort modified | take 5 | object.tag tag:wichtig");
        let names: Vec<&str> = line.commands.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["objects", "sort", "take", "object.tag"]);
        assert!(!line.preview && line.assign.is_none());
        let kind = &line.commands[0].arguments[0];
        assert_eq!(kind.name.as_ref().unwrap().0, "kind");
        assert_eq!(kind.value, Value::Word("text/note".into()));
        assert_eq!(kind.span, 8..22);
        assert_eq!(line.commands[2].arguments[0].name, None);
    }

    #[test]
    fn variables_and_previews() {
        let line = good("alt = objects");
        assert_eq!(line.assign.unwrap().0, "alt");
        let line = good("preview $alt | object.discard");
        assert!(line.preview);
        assert_eq!(line.source, Source::Variable("alt".into(), 8..12));
        assert_eq!(line.commands.len(), 1);
        assert!(good("Vorschau store.snapshot").preview);
        assert!(good("$alt").commands.is_empty());
    }

    #[test]
    fn lists_keep_their_source() {
        let line = good("take 1,5");
        let one_five = Vec::from(["1", "5"].map(|n| Value::Word(n.into())));
        assert_eq!(
            line.commands[0].arguments[0].value,
            Value::List(one_five, "1,5".into())
        );
        let line = good("object.tag tag: \"zwei Wörter\"");
        assert_eq!(
            line.commands[0].arguments[0].value,
            Value::Text("zwei Wörter".into())
        );
    }

    #[test]
    fn mistakes_are_located() {
        assert_eq!(parse("   "), Ok(None));
        assert_eq!(mistake("objects \"offen"), (Mistake::OpenQuote, "\"offen"));
        assert_eq!(mistake("objects |"), (Mistake::NoCommand, "|"));
        assert_eq!(mistake("objects | | take"), (Mistake::NoCommand, "|"));
        assert_eq!(mistake("object.tag tag:"), (Mistake::NoValue, "tag:"));
        assert_eq!(
            mistake("object.tag tag: | count"),
            (Mistake::NoValue, "tag:")
        );
        assert_eq!(mistake("objects $"), (Mistake::NoVariable, "$"));
        assert_eq!(mistake("12 objects"), (Mistake::NotAName, "12"));
        assert_eq!(mistake("$x y"), (Mistake::NotAName, "y"));
        assert_eq!(mistake("preview"), (Mistake::NoCommand, ""));
        assert_eq!(mistake("tag:x"), (Mistake::NotAName, "tag:"));
    }

    #[test]
    fn quoted_texts_come_back() {
        for text in [
            "einfach",
            "zwei Wörter",
            "a\"b\\c",
            "Zeile\nzwei",
            "",
            "a,b",
            "$x",
            "x:y",
            "|",
        ] {
            let line = good(&alloc::format!("read {}", quote(text)));
            let value = match &line.commands[0].arguments[0].value {
                Value::Word(found) | Value::Text(found) => found.as_str(),
                other => panic!("{other:?}"),
            };
            assert_eq!(value, text);
        }
    }
}
