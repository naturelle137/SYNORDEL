//! Line break opportunities after UAX #14, reduced to what European text and
//! single ideographs need. No dictionary, no hyphenation.

/// Where a line may or must end. `at` is the byte offset of the next line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Break {
    pub at: usize,
    pub mandatory: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Class {
    /// Newline and paragraph separators.
    Mandatory,
    CarriageReturn,
    Space,
    ZeroWidthSpace,
    /// Combining marks and joiners: part of the character before.
    Combining,
    /// No break on either side: no-break space, word joiner.
    Glue,
    Open,
    /// Closing punctuation, exclamation marks, infix separators.
    Close,
    Quote,
    /// Break after: hyphen, soft hyphen, dashes.
    After,
    Slash,
    Numeric,
    Ideograph,
    Letter,
}

fn class(c: char) -> Class {
    match c {
        '\n' | '\u{0B}' | '\u{0C}' | '\u{85}' | '\u{2028}' | '\u{2029}' => Class::Mandatory,
        '\r' => Class::CarriageReturn,
        ' '
        | '\t'
        | '\u{1680}'
        | '\u{2000}'..='\u{2006}'
        | '\u{2008}'..='\u{200A}'
        | '\u{205F}' => Class::Space,
        '\u{200B}' => Class::ZeroWidthSpace,
        '\u{0300}'..='\u{036F}'
        | '\u{0483}'..='\u{0489}'
        | '\u{200D}'
        | '\u{FE00}'..='\u{FE0F}' => Class::Combining,
        '\u{A0}' | '\u{202F}' | '\u{2007}' | '\u{2060}' | '\u{FEFF}' | '\u{2011}' => Class::Glue,
        '(' | '[' | '{' | '¿' | '¡' | '‚' | '„' | '\u{3008}' | '\u{300C}' | '\u{300E}'
        | '\u{FF08}' => Class::Open,
        ')' | ']' | '}' | '!' | '?' | ',' | '.' | ':' | ';' | '…' | '%' | '‰' | '°'
        | '\u{3001}' | '\u{3002}' | '\u{3009}' | '\u{300D}' | '\u{300F}' | '\u{FF01}'
        | '\u{FF09}' | '\u{FF0C}' | '\u{FF1F}' => Class::Close,
        '"' | '\'' | '«' | '»' | '‹' | '›' | '“' | '”' | '‘' | '’' => Class::Quote,
        '-' | '\u{AD}' | '\u{2010}' | '\u{2012}' | '–' | '—' => Class::After,
        '/' => Class::Slash,
        '0'..='9' => Class::Numeric,
        '\u{2E80}'..='\u{2FFF}'
        | '\u{3041}'..='\u{33FF}'
        | '\u{3400}'..='\u{4DBF}'
        | '\u{4E00}'..='\u{9FFF}'
        | '\u{AC00}'..='\u{D7A3}'
        | '\u{F900}'..='\u{FAFF}'
        | '\u{1F000}'..='\u{1FAFF}' => Class::Ideograph,
        _ => Class::Letter,
    }
}

/// Break opportunities of `text` in ascending order. The end of the text is
/// not reported.
pub fn breaks(text: &str) -> impl Iterator<Item = Break> + '_ {
    let mut before: Option<Class> = None;
    // Class of the last character that is not a space, for "( word".
    let mut solid = Class::Letter;
    // A sign before digits belongs to the number.
    let mut sign = false;
    text.char_indices().filter_map(move |(at, c)| {
        let mut next = class(c);
        let Some(prev) = before else {
            before = Some(if next == Class::Combining {
                Class::Letter
            } else {
                next
            });
            solid = next;
            sign = next == Class::After;
            return None;
        };
        if next == Class::Combining
            && !matches!(
                prev,
                Class::Mandatory | Class::CarriageReturn | Class::Space
            )
        {
            return None;
        }
        if next == Class::Combining {
            next = Class::Letter;
        }
        let allowed = match (prev, next) {
            (Class::Mandatory, _) => true,
            (Class::CarriageReturn, next) => next != Class::Mandatory,
            (
                _,
                Class::Mandatory | Class::CarriageReturn | Class::Space | Class::ZeroWidthSpace,
            ) => false,
            (Class::ZeroWidthSpace, _) => true,
            (_, Class::Close | Class::Glue) if prev != Class::Space => false,
            (Class::Space, Class::Close | Class::Glue) => {
                next == Class::Glue && solid != Class::Glue
            }
            (Class::Space, _) => solid != Class::Open,
            (Class::Glue | Class::Open | Class::Quote, _) => false,
            (_, Class::Quote | Class::After | Class::Slash) => false,
            (Class::After, Class::Numeric) => !sign,
            (Class::After, _) => true,
            // Addresses and alternatives, but not 1/2.
            (Class::Slash, next) => next != Class::Numeric,
            (Class::Ideograph, _) | (_, Class::Ideograph) => true,
            _ => false,
        };
        sign =
            next == Class::After && matches!(prev, Class::Space | Class::Open | Class::Mandatory);
        before = Some(next);
        if next != Class::Space {
            solid = next;
        }
        allowed.then_some(Break {
            at,
            mandatory: matches!(prev, Class::Mandatory | Class::CarriageReturn),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Marks opportunities with `|`, forced breaks with `#`.
    fn mark(text: &str) -> String {
        let mut out = String::new();
        let mut from = 0;
        for b in breaks(text) {
            out.push_str(&text[from..b.at]);
            out.push(if b.mandatory { '#' } else { '|' });
            from = b.at;
        }
        out + &text[from..]
    }

    #[test]
    fn opportunities() {
        for (text, expected) in [
            ("zwei  Wörter hier", "zwei  |Wörter |hier"),
            ("Ende. (Neu) „Zitat“ !", "Ende. |(Neu) |„Zitat“ !"),
            ("Nord-Süd-Achse -5 Grad", "Nord-|Süd-|Achse |-5 |Grad"),
            ("10\u{A0}% von 1/2", "10\u{A0}% |von |1/2"),
            ("und/oder a—b", "und/|oder |a—|b"),
            ("a\nb\r\nc\rd", "a\n#b\r\n#c\r#d"),
            ("e\u{301}a x\u{200B}y", "e\u{301}a |x\u{200B}|y"),
            ("漢字です。", "漢|字|で|す。"),
            ("Trenn\u{AD}stelle", "Trenn\u{AD}|stelle"),
            ("\n\n", "\n#\n"),
            ("", ""),
        ] {
            assert_eq!(mark(text), expected);
        }
    }
}
