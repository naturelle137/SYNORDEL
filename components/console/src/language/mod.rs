//! The language of the command line.
//!
//! ```text
//! objects kind:text/note | sort modified | take 5 | object.tag tag:wichtig
//! reise = objects "Lissabon 2026" kind:system/collection
//! preview object.rename $reise name:"Lissabon im Mai"
//! ```
//!
//! A line is a chain of commands. A command has a name and arguments, with the
//! name of the parameter in front (`tag:wichtig`) or in its order. Values are
//! words, texts in quotes, `$variables` and lists (`a,b,c`). What a word means
//! is decided by the type of the parameter it is given to.

mod lexer;
mod parser;

pub use lexer::{Token, TokenKind, tokens};
pub use parser::{PREVIEW, parse};

use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;

/// Bytes of the line something stands in.
pub type Span = Range<usize>;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// Without quotes: becomes what the parameter wants.
    Word(String),
    /// In quotes: always a text or a name.
    Text(String),
    Variable(String),
    /// Values with commas between them. The source is kept because `1,5` is a
    /// number where one is wanted.
    List(Vec<Value>, String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Argument {
    pub name: Option<(String, Span)>,
    pub value: Value,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Command {
    pub name: String,
    pub name_span: Span,
    pub arguments: Vec<Argument>,
}

/// Where a chain begins.
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    /// With its first command.
    None,
    /// With a value kept before.
    Variable(String, Span),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    /// `name = …`
    pub assign: Option<(String, Span)>,
    /// `preview …`: actions only say what they would do.
    pub preview: bool,
    pub source: Source,
    pub commands: Vec<Command>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mistake {
    /// A quote without its counterpart.
    OpenQuote,
    /// Nothing between two bars, or behind the last one.
    NoCommand,
    /// `name:` without a value.
    NoValue,
    /// `$` without a name.
    NoVariable,
    /// A command starts with something that is no name.
    NotAName,
}

/// What is wrong with a line, and where.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    pub mistake: Mistake,
    pub span: Span,
}

/// Whether `text` can be the name of a variable, a parameter or a command.
pub fn is_name(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next().is_some_and(|c| c.is_alphabetic() || c == '_')
        && chars.all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

/// A text the way it can be written in a line.
pub fn quote(text: &str) -> String {
    let plain = !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | '*'));
    if plain {
        return text.into();
    }
    let mut quoted = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '\\' => quoted.extend(['\\', c]),
            '\n' => quoted.push_str("\\n"),
            '\t' => quoted.push_str("\\t"),
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}
