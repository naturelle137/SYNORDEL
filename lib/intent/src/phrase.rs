//! Phrases: how people ask for an action.
//!
//! ```text
//! de: (benenne|nenne) {object} (in|zu) {name} um
//! ```
//!
//! See `README.md` for the format. A phrase is compiled into one or more
//! patterns without alternatives of several words, and matched against the
//! words of a goal from the first to the last.

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use synordel_contracts::actions::ActionDescriptor;
use synordel_i18n::Language;

use crate::words::{FILLERS, Kind, Matcher, Token, fold, letters, stem, tolerance};

/// Patterns one phrase may turn into.
const MAX_PATTERNS: usize = 96;
/// Ways to match one pattern that are looked at.
const MAX_ALIGNMENTS: usize = 128;
/// Cost of one typing error in a word of a phrase.
const TYPO: u32 = 7;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Plain,
    /// `{collection!}`: only something that exists.
    Existing,
    /// `{object^}`: something in Recovery.
    Recovery,
    /// `{object~}`: also something in Recovery.
    Anywhere,
    /// `{text*}`: everything up to the end, word for word.
    Dictation,
    /// `{?!}`: only a real description, not just any words.
    Strict,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Element {
    /// One of these words of the vocabulary.
    Words { any: Vec<u16>, optional: bool },
    /// Index of the parameter.
    Slot { parameter: usize, mode: Mode },
    /// `{?}`: a description of objects, spread over the parameters `text`,
    /// `kind`, `collection`, `from`, `to`.
    Query { strict: bool },
}

#[derive(Clone, Debug)]
pub struct Pattern {
    /// Index of the descriptor.
    pub action: usize,
    pub language: Option<Language>,
    pub elements: Vec<Element>,
    /// Arguments the phrase itself gives: parameter and text of the value.
    pub constants: Vec<(usize, String)>,
}

/// Part of a goal that fills a slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bind {
    /// `None` for `{?}`.
    pub parameter: Option<usize>,
    pub mode: Mode,
    /// Tokens `from..to`.
    pub from: usize,
    pub to: usize,
}

#[derive(Clone, Debug)]
pub struct Alignment {
    pub binds: Vec<Bind>,
    pub cost: u32,
    /// Words of the phrase that were found.
    pub literals: u32,
}

#[derive(Default)]
pub struct Vocabulary {
    words: Vec<String>,
    /// As written in the first phrase that has them.
    written: Vec<String>,
    known: BTreeMap<String, u16>,
    stems: BTreeMap<String, Vec<u16>>,
    letters: Vec<u32>,
}

/// Prepositions that contain an article.
const CONTRACTED: &[(&str, &str)] = &[
    ("vom", "von"),
    ("zum", "zu"),
    ("zur", "zu"),
    ("im", "in"),
    ("ins", "in"),
    ("beim", "bei"),
    ("ans", "an"),
    ("aufs", "auf"),
    ("fuers", "fuer"),
];

/// For each token the words it can be and what that costs.
pub type Reading = Vec<Vec<(u16, u32)>>;

impl Vocabulary {
    fn add(&mut self, written: &str) -> u16 {
        let word = fold(written);
        let word = word.as_str();
        if let Some(&id) = self.known.get(word) {
            return id;
        }
        let id = self.words.len() as u16;
        self.words.push(word.to_string());
        self.written.push(written.to_string());
        self.known.insert(word.to_string(), id);
        self.stems
            .entry(stem(word).to_string())
            .or_default()
            .push(id);
        self.letters.push(letters(word));
        id
    }

    fn read_word(&self, token: &Token) -> Vec<(u16, u32)> {
        if token.kind == Kind::Quoted {
            return Vec::new();
        }
        let mut out = Vec::new();
        let word = token.norm.as_str();
        if let Some(&id) = self.known.get(word) {
            out.push((id, 0));
        }
        if let Some(same) = self.stems.get(stem(word)) {
            out.extend(
                same.iter()
                    .filter(|id| self.words[**id as usize] != word)
                    .map(|id| (*id, 1)),
            );
        }
        // `vom Plan` where a phrase says `von {object}`.
        let whole = CONTRACTED.iter().find(|(short, _)| *short == word);
        if let Some(&id) = whole.and_then(|(_, whole)| self.known.get(*whole))
            && !out.iter().any(|(known, _)| *known == id)
        {
            out.push((id, 1));
        }
        // A word that exists is not a typing error of another one.
        if !out.is_empty() || token.kind == Kind::Mark {
            return out;
        }
        let limit = tolerance(word.len());
        if limit == 0 {
            return out;
        }
        let matcher = Matcher::new(word);
        for (id, other) in self.words.iter().enumerate() {
            let differing = (matcher.letters ^ self.letters[id]).count_ones() as usize;
            if differing > 2 * limit || other.len() < 4 {
                continue;
            }
            // `heller` is not `keller`: the first letter is rarely wrong.
            if other.as_bytes()[0] != word.as_bytes()[0]
                && other.as_bytes().get(1) != word.as_bytes().first()
            {
                continue;
            }
            if let Some(errors) = matcher.typos(other, limit) {
                out.push((id as u16, errors as u32 * TYPO));
            }
        }
        out
    }

    /// A word as it is shown.
    pub fn written(&self, id: u16) -> &str {
        self.written.get(usize::from(id)).map_or("", String::as_str)
    }

    fn starts_with(&self, id: u16, beginning: &str) -> bool {
        self.words[usize::from(id)].starts_with(beginning)
    }

    pub fn read(&self, tokens: &[Token]) -> Reading {
        tokens.iter().map(|token| self.read_word(token)).collect()
    }
}

/// Syntax tree of a phrase.
enum Node {
    Word(String),
    Slot(String),
    Group(Vec<Vec<Node>>),
}

fn parse(text: &str) -> Result<Vec<Node>, String> {
    let mut chars = text.chars().peekable();
    let nodes = sequence(&mut chars, &[])?;
    Ok(nodes)
}

type Chars<'a> = core::iter::Peekable<core::str::Chars<'a>>;

fn sequence(chars: &mut Chars<'_>, ends: &[char]) -> Result<Vec<Node>, String> {
    let mut out = Vec::new();
    loop {
        let Some(&c) = chars.peek() else {
            return match ends.is_empty() {
                true => Ok(out),
                false => Err("a bracket is not closed".into()),
            };
        };
        if ends.contains(&c) {
            return Ok(out);
        }
        match c {
            ' ' => {
                chars.next();
            }
            '{' => {
                chars.next();
                let name: String = chars.by_ref().take_while(|c| *c != '}').collect();
                out.push(Node::Slot(name));
            }
            '(' | '[' => {
                chars.next();
                let close = if c == '(' { ')' } else { ']' };
                let mut alternatives = Vec::new();
                if c == '[' {
                    alternatives.push(Vec::new());
                }
                loop {
                    alternatives.push(sequence(chars, &['|', close])?);
                    if chars.next() == Some(close) {
                        break;
                    }
                }
                out.push(Node::Group(alternatives));
            }
            ')' | ']' | '}' | '|' => return Err(alloc::format!("`{c}` without a beginning")),
            ':' | ',' => {
                chars.next();
                out.push(Node::Word(c.to_string()));
            }
            _ => {
                let mut word = String::new();
                while let Some(&c) = chars.peek()
                    && !" {}()[]|:,".contains(c)
                {
                    word.push(c);
                    chars.next();
                }
                // Goals are read without them, too.
                if !FILLERS.contains(&word.as_str()) {
                    out.push(Node::Word(word));
                }
            }
        }
    }
}

struct Draft {
    elements: Vec<Element>,
    constants: Vec<(usize, String)>,
}

fn expand(
    nodes: &[Node],
    action: &ActionDescriptor,
    vocabulary: &mut Vocabulary,
) -> Result<Vec<Draft>, String> {
    let mut out = alloc::vec![Draft {
        elements: Vec::new(),
        constants: Vec::new(),
    }];
    for node in nodes {
        match node {
            Node::Word(word) => {
                let id = vocabulary.add(word);
                for draft in &mut out {
                    draft.elements.push(Element::Words {
                        any: alloc::vec![id],
                        optional: false,
                    });
                }
            }
            Node::Slot(slot) => {
                let (name, constant) = match slot.split_once('=') {
                    Some((name, value)) => (name, Some(value)),
                    None => (slot.as_str(), None),
                };
                let (name, mode) = match name.chars().last() {
                    Some('!') => (&name[..name.len() - 1], Mode::Existing),
                    Some('^') => (&name[..name.len() - 1], Mode::Recovery),
                    Some('~') => (&name[..name.len() - 1], Mode::Anywhere),
                    Some('*') => (&name[..name.len() - 1], Mode::Dictation),
                    _ => (name, Mode::Plain),
                };
                if name == "?" {
                    let strict = mode == Mode::Existing;
                    out.iter_mut()
                        .for_each(|d| d.elements.push(Element::Query { strict }));
                    continue;
                }
                let parameter = action.parameters.iter().position(|p| p.name == name);
                let parameter = parameter.ok_or_else(|| alloc::format!("no parameter `{name}`"))?;
                for draft in &mut out {
                    match constant {
                        Some(value) => draft.constants.push((parameter, value.into())),
                        None => draft.elements.push(Element::Slot { parameter, mode }),
                    }
                }
            }
            Node::Group(alternatives) => {
                let single = |nodes: &Vec<Node>| match nodes.as_slice() {
                    [Node::Word(word)] => Some(word.clone()),
                    _ => None,
                };
                let words: Vec<String> = alternatives.iter().filter_map(single).collect();
                let optional = alternatives.iter().any(Vec::is_empty);
                let mut variants = Vec::new();
                if !words.is_empty() {
                    let any = words.iter().map(|word| vocabulary.add(word)).collect();
                    variants.push(Draft {
                        elements: alloc::vec![Element::Words { any, optional }],
                        constants: Vec::new(),
                    });
                } else if optional {
                    variants.push(Draft {
                        elements: Vec::new(),
                        constants: Vec::new(),
                    });
                }
                for alternative in alternatives {
                    if alternative.is_empty() || single(alternative).is_some() {
                        continue;
                    }
                    variants.extend(expand(alternative, action, vocabulary)?);
                }
                let mut all = Vec::new();
                for draft in &out {
                    for variant in &variants {
                        all.push(Draft {
                            elements: [&draft.elements[..], &variant.elements[..]].concat(),
                            constants: [&draft.constants[..], &variant.constants[..]].concat(),
                        });
                    }
                }
                if all.len() > MAX_PATTERNS {
                    return Err("too many alternatives".into());
                }
                out = all;
            }
        }
    }
    Ok(out)
}

/// `de: …` or `en: …`; without it the phrase belongs to no language.
pub fn language(phrase: &str) -> (Option<Language>, &str) {
    let phrase = phrase.trim();
    if let Some(rest) = phrase.strip_prefix("de:") {
        (Some(Language::German), rest.trim())
    } else if let Some(rest) = phrase.strip_prefix("en:") {
        (Some(Language::English), rest.trim())
    } else {
        (None, phrase)
    }
}

/// Compiles one phrase of a descriptor. The error says what is wrong with it.
pub fn compile(
    descriptor: &ActionDescriptor,
    action: usize,
    phrase: usize,
    vocabulary: &mut Vocabulary,
) -> Result<Vec<Pattern>, String> {
    let (language, text) = language(&descriptor.phrases[phrase]);
    let nodes = parse(text)?;
    if nodes.is_empty() {
        return Err("the phrase is empty".into());
    }
    let drafts = expand(&nodes, descriptor, vocabulary)?;
    for draft in &drafts {
        let slots = |e: &Element| matches!(e, Element::Slot { .. } | Element::Query { .. });
        let neighbours = draft
            .elements
            .windows(2)
            .any(|w| slots(&w[0]) && slots(&w[1]));
        // `nenne {object} {name}` works because an object has to be found, but
        // three in a row would be guessing.
        let three = draft.elements.windows(3).any(|w| w.iter().all(slots));
        if three || neighbours && draft.elements.iter().filter(|e| slots(e)).count() > 2 {
            return Err("too many parameters without a word between them".into());
        }
        let last = draft.elements.len().saturating_sub(1);
        let early = draft.elements[..last].iter().any(|e| {
            matches!(
                e,
                Element::Slot {
                    mode: Mode::Dictation,
                    ..
                }
            )
        });
        if early {
            return Err("`*` is only possible at the end".into());
        }
    }
    Ok(drafts
        .into_iter()
        .map(|draft| Pattern {
            action,
            language,
            elements: draft.elements,
            constants: draft.constants,
        })
        .collect())
}

impl Pattern {
    /// Quick test: every required word occurs somewhere.
    fn possible(&self, reading: &Reading) -> bool {
        self.elements.iter().all(|element| match element {
            Element::Words { any, optional } => {
                *optional || reading.iter().flatten().any(|(id, _)| any.contains(id))
            }
            _ => true,
        })
    }

    /// All ways to read `tokens` as this pattern.
    pub fn align(&self, tokens: &[Token], reading: &Reading) -> Vec<Alignment> {
        let mut out = Vec::new();
        if self.possible(reading) {
            let mut search = Search {
                tokens,
                reading,
                binds: Vec::new(),
                out: &mut out,
            };
            search.run(&self.elements, 0, 0, 0);
        }
        out
    }

    /// Without any word of its own, such as `{object}`.
    pub fn is_bare(&self) -> bool {
        !self.elements.iter().any(|element| {
            matches!(
                element,
                Element::Words {
                    optional: false,
                    ..
                }
            )
        })
    }
}

/// How far an unfinished goal follows a pattern.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    /// The element that comes next, or is not finished.
    pub element: usize,
    /// First token of what is typed for it.
    pub token: usize,
    pub cost: u32,
    /// Words of the phrase that are complete.
    pub literals: u32,
}

impl Pattern {
    /// Reads the beginning of a goal up to the first slot. The last token may
    /// be a part of a word.
    pub fn begin(
        &self,
        tokens: &[Token],
        reading: &Reading,
        vocabulary: &Vocabulary,
    ) -> Option<Progress> {
        let mut progress = Progress {
            element: 0,
            token: 0,
            cost: 0,
            literals: 0,
        };
        for (index, element) in self.elements.iter().enumerate() {
            progress.element = index;
            let Some(token) = tokens.get(progress.token) else {
                return Some(progress);
            };
            let Element::Words { any, optional } = element else {
                return Some(progress);
            };
            let found = reading[progress.token]
                .iter()
                .filter(|(id, _)| any.contains(id));
            if let Some(cost) = found.map(|(_, cost)| *cost).min() {
                progress.cost += cost;
                progress.literals += 1;
                progress.token += 1;
                continue;
            }
            let unfinished = progress.token + 1 == tokens.len()
                && token.kind == Kind::Word
                && any
                    .iter()
                    .any(|id| vocabulary.starts_with(*id, &token.norm));
            if unfinished {
                return Some(progress);
            }
            if !optional {
                return None;
            }
        }
        progress.element = self.elements.len();
        (progress.token >= tokens.len()).then_some(progress)
    }
}

struct Search<'a> {
    tokens: &'a [Token],
    reading: &'a Reading,
    binds: Vec<Bind>,
    out: &'a mut Vec<Alignment>,
}

impl Search<'_> {
    fn run(&mut self, elements: &[Element], at: usize, cost: u32, literals: u32) {
        if self.out.len() >= MAX_ALIGNMENTS {
            return;
        }
        let Some((element, rest)) = elements.split_first() else {
            if self.tokens[at..].iter().all(|token| token.is(",")) {
                self.out.push(Alignment {
                    binds: self.binds.clone(),
                    cost,
                    literals,
                });
            }
            return;
        };
        let (parameter, mode) = match element {
            Element::Words { any, optional } => {
                if *optional {
                    self.run(rest, at, cost, literals);
                }
                let Some(token) = self.tokens.get(at) else {
                    return;
                };
                let found = self.reading[at].iter().filter(|(id, _)| any.contains(id));
                if let Some(best) = found.map(|(_, cost)| *cost).min() {
                    self.run(rest, at + 1, cost + best, literals + 1);
                } else if token.is(",") && at > 0 {
                    self.run(elements, at + 1, cost, literals);
                }
                return;
            }
            Element::Slot { parameter, mode } => (Some(*parameter), *mode),
            Element::Query { strict: true } => (None, Mode::Strict),
            Element::Query { strict: false } => (None, Mode::Plain),
        };
        let mut bind = Bind {
            parameter,
            mode,
            from: at,
            to: self.tokens.len(),
        };
        if mode == Mode::Dictation {
            if at < self.tokens.len() {
                self.binds.push(bind);
                self.run(rest, self.tokens.len(), cost, literals);
                self.binds.pop();
            }
            return;
        }
        for to in at + 1..=self.tokens.len() {
            bind.to = to;
            self.binds.push(bind);
            self.run(rest, to, cost, literals);
            self.binds.pop();
        }
    }
}
