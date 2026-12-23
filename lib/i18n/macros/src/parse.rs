//! The part of TOML that message files need: comments, `[section]`,
//! `key = "text"` and `key = { one = "…", other = "…" }`.

/// Name, line and text of a message. Keys of a section are joined with `_`.
#[derive(Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    pub line: usize,
    pub text: Text,
}

#[derive(Debug, PartialEq)]
pub enum Text {
    Plain(String),
    Plural {
        zero: Option<String>,
        one: String,
        other: String,
    },
}

type Failure = (usize, String);

struct Cursor<'t> {
    rest: &'t str,
    line: usize,
}

pub fn parse(source: &str) -> Result<Vec<Entry>, Failure> {
    let mut cursor = Cursor {
        rest: source,
        line: 1,
    };
    let mut section = String::new();
    let mut entries: Vec<Entry> = Vec::new();
    loop {
        cursor.skip(true);
        if cursor.rest.is_empty() {
            return Ok(entries);
        }
        if cursor.take('[') {
            section = cursor.key()?;
            cursor.expect(']')?;
        } else {
            let line = cursor.line;
            let key = cursor.key()?;
            let name = if section.is_empty() {
                key
            } else {
                format!("{section}_{key}")
            };
            if entries.iter().any(|e| e.name == name) {
                return Err((line, format!("`{name}` appears twice")));
            }
            cursor.expect('=')?;
            let text = cursor.value()?;
            entries.push(Entry { name, line, text });
        }
        cursor.skip(false);
        if !cursor.rest.is_empty() && !cursor.rest.starts_with(['\n', '\r']) {
            return Err(cursor.fail("expected the end of the line"));
        }
    }
}

impl Cursor<'_> {
    fn fail(&self, message: &str) -> Failure {
        (self.line, message.to_string())
    }

    /// Spaces and comments, with `lines` also line ends.
    fn skip(&mut self, lines: bool) {
        loop {
            if self.rest.starts_with('#') {
                let end = self.rest.find('\n').unwrap_or(self.rest.len());
                self.rest = &self.rest[end..];
            } else if self.rest.starts_with([' ', '\t']) {
                self.rest = &self.rest[1..];
            } else if lines && self.rest.starts_with(['\n', '\r']) {
                self.line += self.rest.starts_with('\n') as usize;
                self.rest = &self.rest[1..];
            } else {
                return;
            }
        }
    }

    fn take(&mut self, c: char) -> bool {
        self.skip(false);
        match self.rest.strip_prefix(c) {
            Some(rest) => {
                self.rest = rest;
                true
            }
            None => false,
        }
    }

    fn expect(&mut self, c: char) -> Result<(), Failure> {
        if self.take(c) {
            Ok(())
        } else {
            Err(self.fail(&format!("expected `{c}`")))
        }
    }

    fn key(&mut self) -> Result<String, Failure> {
        self.skip(false);
        let end = self
            .rest
            .find(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'))
            .unwrap_or(self.rest.len());
        let (key, rest) = self.rest.split_at(end);
        if !key.starts_with(|c: char| c.is_ascii_lowercase()) {
            return Err(self.fail("expected a name in snake case"));
        }
        self.rest = rest;
        Ok(key.to_string())
    }

    fn value(&mut self) -> Result<Text, Failure> {
        if !self.take('{') {
            return self.string().map(Text::Plain);
        }
        let (mut zero, mut one, mut other) = (None, None, None);
        loop {
            self.skip(true);
            if self.take('}') {
                break;
            }
            let key = self.key()?;
            self.expect('=')?;
            let text = self.string()?;
            let slot = match key.as_str() {
                "zero" => &mut zero,
                "one" => &mut one,
                "other" => &mut other,
                _ => return Err(self.fail("plural forms are `zero`, `one` and `other`")),
            };
            if slot.replace(text).is_some() {
                return Err(self.fail(&format!("`{key}` appears twice")));
            }
            self.skip(true);
            if !self.take(',') {
                self.skip(true);
                self.expect('}')?;
                break;
            }
        }
        match (one, other) {
            (Some(one), Some(other)) => Ok(Text::Plural { zero, one, other }),
            _ => Err(self.fail("a plural needs `one` and `other`")),
        }
    }

    fn string(&mut self) -> Result<String, Failure> {
        self.expect('"')?;
        let mut text = String::new();
        let mut chars = self.rest.char_indices();
        while let Some((at, c)) = chars.next() {
            match c {
                '"' => {
                    self.rest = &self.rest[at + 1..];
                    return Ok(text);
                }
                '\n' => break,
                '\\' => match chars.next().map(|(_, c)| c) {
                    Some('n') => text.push('\n'),
                    Some('t') => text.push('\t'),
                    Some(c @ ('"' | '\\')) => text.push(c),
                    Some('u') => {
                        let code: String = chars.by_ref().take(4).map(|(_, c)| c).collect();
                        let c = u32::from_str_radix(&code, 16)
                            .ok()
                            .and_then(char::from_u32)
                            .ok_or_else(|| self.fail("`\\u` needs four hexadecimal digits"))?;
                        text.push(c);
                    }
                    _ => return Err(self.fail("unknown escape sequence")),
                },
                c => text.push(c),
            }
        }
        Err(self.fail("the text does not end on this line"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_sections_plurals_and_escapes() {
        let entries = parse(
            "# Texts\nopen = \"Öffnen\" # button\n\n[menu]\ncopy = \"a\\n\\\"b\\\"\\u00e4\"\n\
             items = { one = \"{count} Objekt\", other = \"{count} Objekte\" }\n\
             more = {\n  zero = \"none\", # why\n  one = \"1\",\n  other = \"n\",\n}\n",
        )
        .unwrap();
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["open", "menu_copy", "menu_items", "menu_more"]);
        assert_eq!(entries[1].text, Text::Plain("a\n\"b\"ä".into()));
        assert_eq!(entries[1].line, 5);
        assert!(matches!(&entries[3].text, Text::Plural { zero: Some(z), .. } if z == "none"));
    }

    #[test]
    fn names_the_line_of_a_mistake() {
        for (source, line, part) in [
            ("a = \"x\"\na = \"y\"", 2, "twice"),
            ("\n\nA = \"x\"", 3, "snake case"),
            ("a = \"x", 1, "does not end"),
            ("a = { one = \"x\" }", 1, "needs"),
            ("a = { few = \"x\" }", 1, "plural forms"),
            ("a = \"x\" b", 1, "end of the line"),
            ("a \"x\"", 1, "`=`"),
            ("a = \"\\q\"", 1, "escape"),
        ] {
            let (at, message) = parse(source).unwrap_err();
            assert_eq!(at, line, "{source}");
            assert!(message.contains(part), "{message}");
        }
    }
}
