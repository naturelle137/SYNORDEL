//! What tells objects apart in a sentence: place, time and, if that is not
//! enough, their order.

use alloc::string::String;

use synordel_contracts::common::ObjectId;
use synordel_i18n::Locale;

use crate::{Texts, quote};

/// An object with a name that may not be its alone.
#[derive(Clone, Copy, Debug)]
pub struct Alike<'a> {
    pub id: ObjectId,
    pub recovery: bool,
    /// Name of a collection it is in.
    pub collection: Option<&'a str>,
    pub created: i64,
    pub modified: i64,
}

/// `in „Arbeit“, geändert 23.12.2026, 14:00`
fn place(object: &Alike<'_>, locale: Locale) -> String {
    let texts = Texts::new(locale);
    let changed = texts.alike_changed(locale.date_time(object.modified));
    let place = match (object.recovery, object.collection) {
        (true, _) => String::from(texts.alike_recovery()),
        (false, Some(name)) => texts.alike_collection(quote(name, locale)),
        (false, None) => return changed,
    };
    alloc::format!("{place}, {changed}")
}

/// What tells `own` from `others`, which have the same name. Objects of one
/// place and minute are numbered in the order they were made, so that every
/// sentence about them says the same.
pub fn remark<'a>(
    own: &Alike<'_>,
    others: impl Iterator<Item = Alike<'a>>,
    locale: Locale,
) -> String {
    let base = place(own, locale);
    let (mut count, mut before) = (1i64, 0i64);
    for other in others.filter(|other| other.id != own.id && place(other, locale) == base) {
        count += 1;
        before += i64::from((other.created, other.id) < (own.created, own.id));
    }
    if count == 1 {
        return base;
    }
    let texts = Texts::new(locale);
    let order = texts.alike_order(locale.number(before + 1), locale.number(count));
    alloc::format!("{base}, {order}")
}

/// Most lines of a list of objects, so that it fits into a message.
pub const MAX_LINES: usize = 200;

/// The last line of a list that was cut.
pub fn further(count: usize, locale: Locale) -> String {
    Texts::new(locale).alike_further(locale.number(count as i64))
}
