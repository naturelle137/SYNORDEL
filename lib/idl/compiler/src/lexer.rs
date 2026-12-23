use std::fmt;

use crate::{Diagnostic, Position};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Token {
    Word(String),
    Number(u64),
    Text(String),
    Doc(String),
    /// `->`
    Arrow,
    Symbol(char),
    End,
}

impl fmt::Display for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Token::Word(word) => write!(f, "`{word}`"),
            Token::Number(number) => write!(f, "`{number}`"),
            Token::Text(text) => write!(f, "\"{text}\""),
            Token::Doc(_) => f.write_str("documentation comment"),
            Token::Arrow => f.write_str("`->`"),
            Token::Symbol(symbol) => write!(f, "`{symbol}`"),
            Token::End => f.write_str("end of file"),
        }
    }
}

pub fn lex(file: &str, text: &str) -> Result<Vec<(Token, Position)>, Diagnostic> {
    let mut tokens = Vec::new();
    let mut end = Position::START;
    for (index, line) in text.lines().enumerate() {
        let line_number = index as u32 + 1;
        lex_line(file, line_number, line, &mut tokens)?;
        end = Position {
            line: line_number,
            column: line.chars().count() as u32 + 1,
        };
    }
    tokens.push((Token::End, end));
    Ok(tokens)
}

/// No token spans lines, so each line is lexed on its own.
fn lex_line(
    file: &str,
    line_number: u32,
    line: &str,
    tokens: &mut Vec<(Token, Position)>,
) -> Result<(), Diagnostic> {
    let characters: Vec<char> = line.chars().collect();
    let mut at = 0;
    while at < characters.len() {
        let start = at;
        let position = Position {
            line: line_number,
            column: start as u32 + 1,
        };
        let character = characters[at];
        let run = |from: usize, accept: fn(char) -> bool| {
            characters[from..]
                .iter()
                .position(|&c| !accept(c))
                .map_or(characters.len(), |length| from + length)
        };
        let rest = |from: usize| characters[from..].iter().collect::<String>();
        let token = if character.is_whitespace() {
            at += 1;
            continue;
        } else if characters[at..].starts_with(&['/', '/']) {
            if characters[at..].starts_with(&['/', '/', '/']) {
                let doc = rest(at + 3);
                let doc = doc.strip_prefix(' ').unwrap_or(&doc).trim_end();
                tokens.push((Token::Doc(doc.to_string()), position));
            }
            return Ok(());
        } else if character.is_ascii_alphabetic() || character == '_' {
            at = run(at, |c| c.is_ascii_alphanumeric() || c == '_');
            Token::Word(characters[start..at].iter().collect())
        } else if character.is_ascii_digit() {
            at = run(at, |c| c.is_ascii_alphanumeric() || c == '_');
            let digits: String = characters[start..at].iter().collect();
            let number = digits
                .parse()
                .map_err(|_| Diagnostic::new(file, position, format!("bad number `{digits}`")))?;
            Token::Number(number)
        } else if character == '"' {
            at = run(at + 1, |c| c != '"');
            if at == characters.len() {
                return Err(Diagnostic::new(file, position, "missing closing `\"`"));
            }
            at += 1;
            Token::Text(characters[start + 1..at - 1].iter().collect())
        } else if characters[at..].starts_with(&['-', '>']) {
            at += 2;
            Token::Arrow
        } else if "{}()<>[],;:!.".contains(character) {
            at += 1;
            Token::Symbol(character)
        } else {
            return Err(Diagnostic::new(
                file,
                position,
                format!("unexpected character `{character}`"),
            ));
        };
        tokens.push((token, position));
    }
    Ok(())
}
