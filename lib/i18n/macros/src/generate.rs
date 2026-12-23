//! Checks the languages against each other and writes the Rust code.

use crate::parse::{Entry, Text};
use std::fmt::Write;

#[derive(Clone, Debug, PartialEq)]
enum Part {
    Text(String),
    Argument(String, Kind),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    /// Anything that can be displayed.
    Text,
    /// Whole number with grouping.
    Number,
    /// Bytes as kB, MB, …
    Size,
    /// Share of 1.
    Percent,
}

fn parts(text: &str, plural: bool) -> Result<Vec<Part>, String> {
    let mut parts = Vec::new();
    let mut literal = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' | '}' if chars.peek() == Some(&c) => {
                chars.next();
                literal.push(c);
            }
            '}' => return Err("`}` without `{`; write `}}` for the character".into()),
            '{' => {
                let mut inside = String::new();
                loop {
                    match chars.next() {
                        Some('}') => break,
                        Some(c) => inside.push(c),
                        None => return Err("`{` without `}`; write `{{` for the character".into()),
                    }
                }
                let (name, kind) = inside.split_once(':').unwrap_or((&inside, ""));
                let kind = match kind {
                    "" if plural && name == "count" => Kind::Number,
                    "" => Kind::Text,
                    "number" => Kind::Number,
                    "size" => Kind::Size,
                    "percent" => Kind::Percent,
                    _ => return Err(format!("`{kind}` is not number, size or percent")),
                };
                let valid = name.starts_with(|c: char| c.is_ascii_lowercase())
                    && name
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
                if !valid {
                    return Err(format!("`{name}` is not an argument name"));
                }
                if !literal.is_empty() {
                    parts.push(Part::Text(std::mem::take(&mut literal)));
                }
                parts.push(Part::Argument(name.to_string(), kind));
            }
            c => literal.push(c),
        }
    }
    if !literal.is_empty() {
        parts.push(Part::Text(literal));
    }
    Ok(parts)
}

/// Forms of a message with their conditions; the last one always applies.
type Forms = Vec<(Option<i64>, Vec<Part>)>;

fn forms(entry: &Entry) -> Result<Forms, String> {
    Ok(match &entry.text {
        Text::Plain(text) => vec![(None, parts(text, false)?)],
        Text::Plural { zero, one, other } => {
            let mut forms = Vec::new();
            if let Some(zero) = zero {
                forms.push((Some(0), parts(zero, true)?));
            }
            // German and English share the rule: "one" is exactly 1.
            forms.push((Some(1), parts(one, true)?));
            forms.push((None, parts(other, true)?));
            forms
        }
    })
}

/// Arguments in order of appearance; the count of a plural comes first.
fn arguments(entry: &Entry, forms: &Forms) -> Result<Vec<(String, Kind)>, String> {
    let mut list: Vec<(String, Kind)> = Vec::new();
    if matches!(entry.text, Text::Plural { .. }) {
        list.push(("count".into(), Kind::Number));
    }
    // The last form is the complete one: "one" may spell the number out.
    for part in forms.iter().rev().flat_map(|(_, parts)| parts) {
        if let Part::Argument(name, kind) = part {
            match list.iter().find(|(known, _)| known == name) {
                None => list.push((name.clone(), *kind)),
                Some((_, known)) if known == kind => {}
                Some(_) => return Err(format!("`{name}` is used in two ways")),
            }
        }
    }
    Ok(list)
}

pub fn generate(
    visibility: &str,
    name: &str,
    catalogues: &[(String, Vec<Entry>)],
) -> Result<String, String> {
    let (reference_file, reference) = catalogues.last().expect("at least one language");
    for (file, entries) in catalogues {
        for (other_file, others) in catalogues {
            if let Some(extra) = entries
                .iter()
                .find(|e| others.iter().all(|o| o.name != e.name))
            {
                let (line, key) = (extra.line, &extra.name);
                return Err(format!("{file}:{line}: `{key}` is missing in {other_file}"));
            }
        }
    }
    let mut code = format!(
        "/// Texts of this component in all languages.\n#[derive(Clone, Copy, Debug)]\n\
         {visibility} struct {name} {{ locale: ::synordel_i18n::Locale }}\n\
         #[allow(dead_code)]\nimpl {name} {{\n\
         pub fn new(locale: ::synordel_i18n::Locale) -> Self {{ Self {{ locale }} }}\n"
    );
    for entry in reference {
        let at = |file: &str, line: usize, e: String| format!("{file}:{line}: {e}");
        let mut variants = Vec::new();
        for (file, entries) in catalogues {
            let own = entries
                .iter()
                .find(|e| e.name == entry.name)
                .expect("checked above");
            let forms = forms(own).map_err(|e| at(file, own.line, e))?;
            let arguments = arguments(own, &forms).map_err(|e| at(file, own.line, e))?;
            variants.push((file, own.line, forms, arguments));
        }
        let wanted = variants.last().expect("same length").3.clone();
        for (file, line, _, arguments) in &variants {
            let same = arguments.len() == wanted.len()
                && arguments.iter().all(|argument| wanted.contains(argument));
            if !same {
                let message = format!(
                    "`{}` does not have the same arguments as in {reference_file}",
                    entry.name
                );
                return Err(at(file, *line, message));
            }
        }
        let forms: Vec<&Forms> = variants.iter().map(|v| &v.2).collect();
        method(&mut code, entry, &wanted, &forms);
    }
    code.push_str("}\n");
    Ok(code)
}

fn method(code: &mut String, entry: &Entry, arguments: &[(String, Kind)], languages: &[&Forms]) {
    let doc = match &entry.text {
        Text::Plain(text) => text,
        Text::Plural { other, .. } => other,
    };
    let mut out = |text: String| {
        code.push_str(&text);
        code.push('\n');
    };
    out(format!("#[doc = {doc:?}]"));
    let fixed = arguments.is_empty();
    let mut signature = String::from("&self");
    for (name, kind) in arguments {
        let kind = match kind {
            Kind::Text => "impl ::core::fmt::Display",
            Kind::Number => "i64",
            Kind::Size => "u64",
            Kind::Percent => "f64",
        };
        write!(signature, ", r#{name}: {kind}").expect("writing to a string");
    }
    let result = if fixed {
        "&'static str"
    } else {
        "::synordel_i18n::String"
    };
    let name = &entry.name;
    out(format!("pub fn r#{name}({signature}) -> {result} {{"));
    out("match self.locale.language as usize {".into());
    for (index, forms) in languages.iter().enumerate() {
        let pattern = if index + 1 == languages.len() {
            "_".into()
        } else {
            index.to_string()
        };
        let mut body = String::new();
        for (condition, parts) in forms.iter() {
            let text = if fixed {
                let literal: String = parts
                    .iter()
                    .map(|part| match part {
                        Part::Text(text) => text.as_str(),
                        Part::Argument(..) => "",
                    })
                    .collect();
                format!("{literal:?}")
            } else {
                expression(parts)
            };
            match condition {
                Some(value) => {
                    write!(body, "if r#count == {value} {{ {text} }} else ").expect("string");
                }
                None => write!(body, "{{ {text} }}").expect("string"),
            }
        }
        out(format!("{pattern} => {{ {body} }}"));
    }
    out("}\n}".into());
}

fn expression(parts: &[Part]) -> String {
    let mut template = String::new();
    let mut values = String::new();
    for part in parts {
        match part {
            Part::Text(text) => {
                template.push_str(&text.replace('{', "{{").replace('}', "}}"));
            }
            Part::Argument(name, kind) => {
                template.push_str("{}");
                let value = match kind {
                    Kind::Text => format!("r#{name}"),
                    Kind::Number => format!("self.locale.number(r#{name})"),
                    Kind::Size => format!("self.locale.size(r#{name})"),
                    Kind::Percent => format!("self.locale.percent(r#{name})"),
                };
                write!(values, ", {value}").expect("writing to a string");
            }
        }
    }
    format!("::synordel_i18n::format!({template:?}{values})")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::parse;

    fn run(de: &str, en: &str) -> Result<String, String> {
        let read = |name: &str, text| (name.to_string(), parse(text).unwrap());
        generate("pub", "Text", &[read("de", de), read("en", en)])
    }

    #[test]
    fn languages_must_agree() {
        for (de, en, part) in [
            (
                "a = \"x\"\nb = \"x\"",
                "a = \"x\"",
                "de:2: `b` is missing in en",
            ),
            (
                "a = \"x\"",
                "a = \"x\"\nb = \"x\"",
                "en:2: `b` is missing in de",
            ),
            ("a = \"{n}\"", "a = \"{m}\"", "same arguments"),
            ("a = \"{n:number}\"", "a = \"{n}\"", "same arguments"),
            ("a = \"{n\"", "a = \"{n}\"", "without"),
            ("a = \"{n:date}\"", "a = \"{n}\"", "not number"),
            ("a = \"{N}\"", "a = \"{n}\"", "not an argument"),
        ] {
            let error = run(de, en).unwrap_err();
            assert!(error.contains(part), "{error}");
        }
    }

    #[test]
    fn plural_forms_may_spell_the_number_out() {
        let code = run(
            "a = { one = \"ein Objekt\", other = \"{count} Objekte\" }",
            "a = { one = \"one object\", other = \"{count} objects\" }",
        )
        .unwrap();
        assert!(code.contains("r#count: i64"), "{code}");
    }
}
